package kaycue_test

import (
	"database/sql"
	"database/sql/driver"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"math/big"
	"reflect"
	"regexp"
	"runtime"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/ndavrs/KayCue/packages/go"
)

var schema = map[string]kaycue.Table{
	"Events": {
		Source: []string{"app", "events"},
		Columns: []kaycue.Column{
			{Name: "tenant", Type: kaycue.Long},
			{Name: "id", Type: kaycue.Long},
			{Name: "name", Type: kaycue.String},
			{Name: "ts", Type: kaycue.DateTime},
			{Name: "v", Type: kaycue.Real},
			{Name: "ok", Type: kaycue.Bool},
		},
	},
	"Secrets": {Columns: []kaycue.Column{{Name: "key", Type: kaycue.String}}},
}

type rules = map[string]kaycue.AccessRule

var tenant42 = rules{"Events": kaycue.Where(kaycue.Equals("tenant", 42)).Hide("tenant")}

func must[T any](value T, err error) T {
	if err != nil {
		panic(err)
	}
	return value
}

func equal(t *testing.T, got, want any) {
	t.Helper()
	if !reflect.DeepEqual(got, want) {
		t.Errorf("got %#v, want %#v", got, want)
	}
}

func isConfigError(t *testing.T, name string, err error) {
	t.Helper()
	if configError := (*kaycue.ConfigError)(nil); !errors.As(err, &configError) {
		t.Errorf("%s: got the error %v, want a ConfigError", name, err)
	}
}

func newUser(t *testing.T, access rules, options ...kaycue.UserOption) *kaycue.UserQueries {
	t.Helper()
	return must(must(kaycue.New(schema)).ForUser(access, options...))
}

func TestCompile(t *testing.T) {
	user := newUser(t, tenant42)
	out := must(user.Compile("Events | where id == 9007199254740993 and v > 1.5 and ok == true | project id", kaycue.Postgres))
	if !regexp.MustCompile(`^SELECT c1 AS "id" FROM .*"app"\."events".*\$4`).MatchString(out.SQL) {
		t.Error(out.SQL)
	}
	equal(t, out.Params, []any{int64(42), int64(9007199254740993), 1.5, true})
	equal(t, out.Columns, []kaycue.Column{{Name: "id", Type: kaycue.Long}})
	if out := must(user.Compile("Events", kaycue.MySQL)); !regexp.MustCompile("`app`\\.`events`.*\\?").MatchString(out.SQL) {
		t.Error(out.SQL)
	}
	// SQLite drivers cannot bind a boolean, so it becomes an integer.
	equal(t, must(user.Compile("Events | where ok == true", kaycue.SQLite)).Params, []any{int64(42), int64(1)})
	// A whole real stays a float64, and every bit of an integer survives.
	out = must(user.Compile("Events | where v == 3.0 and id == 9223372036854775807", kaycue.Postgres))
	equal(t, out.Params, []any{int64(42), 3.0, int64(math.MaxInt64)})
	// The JSON encoder escapes these characters, and the core must see the original text.
	out = must(user.Compile("Events | where name == '<a href=\"x\">&\u2028é😀'", kaycue.Postgres))
	equal(t, out.Params, []any{int64(42), "<a href=\"x\">&\u2028é😀"})
}

func TestMaxRows(t *testing.T) {
	params := func(options ...kaycue.UserOption) []any {
		return must(newUser(t, tenant42, options...).Compile("Events", kaycue.MySQL)).Params
	}
	equal(t, params(), []any{int64(42)})
	equal(t, params(kaycue.MaxRows(10)), []any{int64(42), int64(10)})
	equal(t, params(kaycue.MaxRows(0)), []any{int64(42), int64(0)})
}

func TestErrorsUseByteOffsets(t *testing.T) {
	user := newUser(t, tenant42)
	query := "Events | where name == 'é😀' and nope == 1"
	_, err := user.Compile(query, kaycue.Postgres)
	var kqlError *kaycue.KQLError
	if !errors.As(err, &kqlError) || len(kqlError.Diagnostics) != 1 {
		t.Fatal(err)
	}
	d := kqlError.Diagnostics[0]
	equal(t, d.Code, "unknown_column")
	equal(t, query[d.Span.Start:d.Span.End], "nope")
	equal(t, err.Error(), d.Message)
	equal(t, must(user.Check(query)), kqlError.Diagnostics)
	equal(t, must(user.Check("Events")), []kaycue.Diagnostic{})
}

func TestCompleteAndHover(t *testing.T) {
	user := newUser(t, tenant42)
	query := "Events | where name == 'é😀' and na"
	found := must(user.Complete(query, len(query)))
	equal(t, query[found.Replace.Start:found.Replace.End], "na")
	equal(t, found.Items, []kaycue.CompletionItem{{Label: "name", InsertText: "name", Kind: "column", Detail: "string"}})
	hover := must(user.Hover(query+"me", len(query)))
	equal(t, hover.Title, "name: string")
	equal(t, hover.Span, kaycue.Span{Start: len(query) - 2, End: len(query) + 2})
	equal(t, must(user.Hover("Events | ", 100)), (*kaycue.Hover)(nil))
	equal(t, must(user.Hover("Events | ", math.MaxInt)), (*kaycue.Hover)(nil))
	if _, err := user.Complete("Events", -1); err == nil {
		t.Error("a negative offset must be an error")
	}
	if _, err := user.Hover("Events", -1); err == nil {
		t.Error("a negative offset must be an error")
	}
}

func TestOffsets(t *testing.T) {
	// The bytes start at 0: a, 1: é, 3: 😀, 7: an invalid byte, 8: b.
	text := "aé😀\xffb"
	for byteOffset, want := range []int{0, 1, 2, 2, 4, 4, 4, 4, 5, 6} {
		equal(t, kaycue.UTF16Offset(text, byteOffset), want)
	}
	for utf16Offset, want := range []int{0, 1, 3, 7, 7, 8, 9} {
		equal(t, kaycue.ByteOffset(text, utf16Offset), want)
	}
	for _, convert := range []func(string, int) int{kaycue.UTF16Offset, kaycue.ByteOffset} {
		equal(t, convert(text, -1), 0)
		equal(t, convert("", 5), 0)
	}
	equal(t, kaycue.UTF16Offset(text, 100), 6)
	equal(t, kaycue.ByteOffset(text, 100), len(text))
}

func TestInvalidUTF8KeepsOffsets(t *testing.T) {
	user := newUser(t, tenant42)
	// Several invalid bytes, a cut-off character, and an encoded surrogate.
	for _, text := range []string{"\xff\xfe\xfd", "\xf0\x9f\x98", "\xed\xa0\x80", "a\x80é"} {
		query := "Events | where name == '" + text + "' and nope == 1"
		d := must(user.Check(query))
		if len(d) != 1 {
			t.Fatalf("%q: %v", text, d)
		}
		equal(t, query[d[0].Span.Start:d[0].Span.End], "nope")
		out := must(user.Compile("Events | where name == '"+text+"'", kaycue.Postgres))
		equal(t, out.Params[1], string([]rune(text)))
	}
}

func TestHiddenNames(t *testing.T) {
	user := newUser(t, tenant42)
	equal(t, must(user.Check("Secrets"))[0].Code, "unknown_table")
	equal(t, must(user.Check("Events | project tenant"))[0].Code, "unknown_column")
	items := must(user.Complete("", 0)).Items
	equal(t, len(items), 1)
	equal(t, items[0].Label, "Events")
	// A user without any rule sees nothing.
	equal(t, must(newUser(t, rules{}).Check("Events"))[0].Code, "unknown_table")
}

type (
	tenantID int64
	region   string
	stringer struct{ id int }
	valuer   int64
)

func (valuer) Value() (driver.Value, error) { return "other", nil }

func TestMistakesNeverAllowMoreRows(t *testing.T) {
	k := must(kaycue.New(schema))
	number := 42
	values := map[string]any{
		"nil":             nil,
		"nil pointer":     (*int)(nil),
		"nil error":       error(nil),
		"pointer":         &number,
		"NaN":             math.NaN(),
		"infinity":        math.Inf(1),
		"float32 NaN":     float32(math.NaN()),
		"string":          "42",
		"bool":            true,
		"fraction":        1.5,
		"inexact float":   float64(1 << 53),
		"large uint64":    uint64(1 << 63),
		"[]byte":          []byte("42"),
		"nil []byte":      []byte(nil),
		"slice":           []int{42},
		"array":           [1]int{42},
		"map":             map[string]int{"equals": 42},
		"struct":          stringer{42},
		"NullInt64":       sql.NullInt64{Int64: 42},
		"valid NullInt64": sql.NullInt64{Int64: 42, Valid: true},
		// This would reach the database as a different value.
		"valuer":      valuer(42),
		"big.Int":     big.NewInt(42),
		"json.Number": json.Number("42"),
		"time":        time.Unix(42, 0),
		"duration":    time.Duration(42),
		"complex":     complex(42, 0),
		"uintptr":     uintptr(42),
		"function":    func() int { return 42 },
		"channel":     make(chan int),
		"condition":   kaycue.Equals("tenant", 42),
	}
	rejected := map[string]kaycue.AccessRule{
		"zero rule":              {},
		"zero rule with Hide":    kaycue.AccessRule{}.Hide("tenant"),
		"no conditions":          kaycue.Where(),
		"nil conditions":         kaycue.Where([]kaycue.Condition(nil)...),
		"zero condition":         kaycue.Where(kaycue.Condition{}),
		"one zero condition":     kaycue.Where(kaycue.Equals("tenant", 42), kaycue.Condition{}),
		"unknown column":         kaycue.Where(kaycue.Equals("typo", 42)),
		"empty column":           kaycue.Where(kaycue.Equals("", 42)),
		"unknown hidden column":  kaycue.AllRows().Hide("typo"),
		"invalid column":         kaycue.Where(kaycue.Equals("tenant\xff", 42)),
		"invalid text":           kaycue.Where(kaycue.Equals("name", "a\xff")),
		"invalid text in a list": kaycue.Where(kaycue.In("name", []string{"a", "a\xff"})),
		"invalid hidden column":  kaycue.AllRows().Hide("tenant\xff"),
		"too large for a real":   kaycue.Where(kaycue.Equals("v", int64(1<<53+1))),
		"mixed list":             kaycue.Where(kaycue.In("tenant", []any{42, true})),
		"list of bytes":          kaycue.Where(kaycue.In("tenant", []byte("42"))),
		"list of raw JSON":       kaycue.Where(kaycue.In("tenant", json.RawMessage("42"))),
	}
	for name, value := range values {
		rejected[name] = kaycue.Where(kaycue.Equals("tenant", value))
		rejected[name+" in a list"] = kaycue.Where(kaycue.In("tenant", []any{42, value}))
	}
	for name, rule := range rejected {
		user, err := k.ForUser(rules{"Events": rule})
		isConfigError(t, name, err)
		if user != nil {
			t.Errorf("%s: got a user", name)
		}
	}
	check := func(name string, access rules, options ...kaycue.UserOption) {
		_, err := k.ForUser(access, options...)
		isConfigError(t, name, err)
	}
	check("unknown table", rules{"Typo": kaycue.AllRows()})
	check("invalid table", rules{"Events\xff": kaycue.AllRows()})
	check("missing map key", rules{"Events": tenant42["Event"]})
	check("nil rules", nil)
	check("negative MaxRows", tenant42, kaycue.MaxRows(-1))
	check("nil option", tenant42, nil)
	if math.MaxInt > math.MaxUint32 {
		check("large MaxRows", tenant42, kaycue.MaxRows(math.MaxInt))
	}
}

func TestChangingTheRulesLaterHasNoEffect(t *testing.T) {
	ids := []int{42}
	conditions := []kaycue.Condition{kaycue.In("tenant", ids)}
	hide := []string{"tenant"}
	rule := kaycue.Where(conditions...).Hide(hide...)
	access := rules{"Events": rule}
	user := newUser(t, access)
	ids[0] = 7
	conditions[0] = kaycue.Equals("tenant", 7)
	hide[0] = "id"
	rule.Hide("name")
	access["Events"] = kaycue.AllRows()
	for _, user := range []*kaycue.UserQueries{user, newUser(t, rules{"Events": rule})} {
		equal(t, must(user.Compile("Events", kaycue.Postgres)).Params, []any{int64(42)})
		equal(t, len(must(user.Check("Events | project tenant"))), 1)
		equal(t, len(must(user.Check("Events | project id, name"))), 0)
	}
}

func TestFilterValues(t *testing.T) {
	params := func(conditions ...kaycue.Condition) []any {
		return must(newUser(t, rules{"Events": kaycue.Where(conditions...)}).Compile("Events", kaycue.Postgres)).Params
	}
	equal(t, params(kaycue.In("tenant", []any{1, 2.0}), kaycue.Equals("v", 3.0), kaycue.Equals("ok", true), kaycue.Equals("name", "a")),
		[]any{int64(1), int64(2), 3.0, true, "a"})
	// An integer for a real column becomes a floating-point number.
	equal(t, params(kaycue.Equals("v", 3)), []any{3.0})
	equal(t, params(kaycue.Equals("ok", false), kaycue.Equals("name", ""), kaycue.Equals("tenant", 0)), []any{false, "", int64(0)})
	equal(t, params(kaycue.Equals("tenant", tenantID(math.MinInt64)), kaycue.Equals("name", region("eu"))), []any{int64(math.MinInt64), "eu"})
	equal(t, params(kaycue.In("tenant", []uint64{math.MaxInt64})), []any{int64(math.MaxInt64)})
	equal(t, params(kaycue.Equals("v", 1e300), kaycue.Equals("v", float32(0.5))), []any{1e300, 0.5})
	for _, condition := range []kaycue.Condition{kaycue.In("tenant", []int{}), kaycue.In("tenant", []int(nil)), kaycue.In[any]("tenant", nil)} {
		out := must(newUser(t, rules{"Events": kaycue.Where(condition)}).Compile("Events", kaycue.Postgres))
		equal(t, out.Params, []any{})
		if !strings.Contains(out.SQL, "WHERE (1 = 0)") {
			t.Error(out.SQL)
		}
	}
}

func TestInvalidSchema(t *testing.T) {
	long := []kaycue.Column{{Name: "a", Type: kaycue.Long}}
	dynamic := []kaycue.Column{{Name: "a", Type: kaycue.Dynamic}}
	for name, tables := range map[string]map[string]kaycue.Table{
		"nil":                 nil,
		"zero table":          {"T": {}},
		"no type":             {"T": {Columns: []kaycue.Column{{Name: "a"}}}},
		"unknown type":        {"T": {Columns: []kaycue.Column{{Name: "a", Type: "integer"}}}},
		"no unit":             {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Timespan}}}},
		"unknown unit":        {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.DateTime, Unit: "s"}}}},
		"invalid unit":        {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.DateTime, Unit: "\xff"}}}},
		"path of no column":   {"T": {Columns: long, Paths: []kaycue.KnownPath{{Column: "b", Path: "c", Type: kaycue.Long}}}},
		"path in a long":      {"T": {Columns: long, Paths: []kaycue.KnownPath{{Column: "a", Path: "c", Type: kaycue.Long}}}},
		"invalid path":        {"T": {Columns: dynamic, Paths: []kaycue.KnownPath{{Column: "a", Path: "b c", Type: kaycue.Long}}}},
		"path without a type": {"T": {Columns: dynamic, Paths: []kaycue.KnownPath{{Column: "a", Path: "b"}}}},
		"invalid path text":   {"T": {Columns: dynamic, Paths: []kaycue.KnownPath{{Column: "a", Path: "['\xff']", Type: kaycue.Long}}}},
		"invalid source name": {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Long, Source: "\xff"}}}},
		"repeated source":     {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Long, Source: "b"}, {Name: "b", Type: kaycue.Long}}}},
		"unit of a long":      {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Long, Unit: kaycue.Seconds}}}},
		"unknown storage":     {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Bool, Storage: "Text"}}}},
		"invalid storage":     {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Bool, Storage: "\xff"}}}},
		"storage of a long":   {"T": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Long, Storage: kaycue.Text}}}},
		"unknown key":         {"T": {Columns: long, Key: "b"}},
		"invalid key":         {"T": {Columns: long, Key: "\xff"}},
		"duplicate column":    {"T": {Columns: append(long, long...)}},
		"empty source":        {"T": {Source: []string{}, Columns: long}},
		"empty source part":   {"T": {Source: []string{""}, Columns: long}},
		"empty name":          {"": {Columns: long}},
		"invalid name":        {"T\xff": {Columns: long}},
		"invalid source":      {"T": {Source: []string{"t\xff"}, Columns: long}},
		"invalid column":      {"T": {Columns: []kaycue.Column{{Name: "a\xff", Type: kaycue.Long}}}},
		"one invalid of two":  {"T": {Columns: long}, "U": {}},
	} {
		_, err := kaycue.New(tables)
		isConfigError(t, name, err)
	}
}

func TestTimesStoredAsIntegers(t *testing.T) {
	k := must(kaycue.New(map[string]kaycue.Table{"Calls": {Columns: []kaycue.Column{
		{Name: "id", Type: kaycue.Long},
		{Name: "ts", Type: kaycue.DateTime, Unit: kaycue.Milliseconds},
		{Name: "d", Type: kaycue.Timespan, Unit: kaycue.Seconds},
	}}}))
	user := must(k.ForUser(rules{"Calls": kaycue.AllRows()}))
	out := must(user.Compile("Calls | where ts > datetime(2024-01-01) and d > 1m", kaycue.SQLite))
	equal(t, out.Params, []any{int64(1704067200000), int64(60)})
	equal(t, out.Columns, []kaycue.Column{
		{Name: "id", Type: kaycue.Long}, {Name: "ts", Type: kaycue.DateTime}, {Name: "d", Type: kaycue.Timespan},
	})
}

func TestTextBooleansAndKey(t *testing.T) {
	k := must(kaycue.New(map[string]kaycue.Table{"Runs": {Columns: []kaycue.Column{
		{Name: "id", Type: kaycue.Long}, {Name: "failed", Type: kaycue.Bool, Storage: kaycue.Text},
	}, Key: "id"}}))
	user := must(k.ForUser(rules{"Runs": kaycue.Where(kaycue.Equals("failed", true))}))
	out := must(user.Compile("Runs | project failed", kaycue.SQLite))
	equal(t, out.Params, []any{"true"})
	equal(t, out.Columns, []kaycue.Column{{Name: "failed", Type: kaycue.Bool}})
	equal(t, out.Key, &kaycue.Column{Name: "kaycue_key", Type: kaycue.Long})
	if key := must(user.Compile("Runs | count", kaycue.SQLite)).Key; key != nil {
		t.Error(key)
	}
	_, err := k.ForUser(rules{"Runs": kaycue.AllRows().Hide("id")})
	isConfigError(t, "hidden key", err)
}

func TestKnownPaths(t *testing.T) {
	k := must(kaycue.New(map[string]kaycue.Table{"Docs": {
		Columns: []kaycue.Column{{Name: "input", Type: kaycue.Dynamic}},
		Paths: []kaycue.KnownPath{
			{Column: "input", Path: "command", Type: kaycue.String},
			{Column: "input", Path: "exit.code", Type: kaycue.Long},
			{Column: "input", Path: "['file-path']", Type: kaycue.String},
		},
	}}))
	user := must(k.ForUser(rules{"Docs": kaycue.AllRows()}))
	found := [][2]string{}
	for _, item := range must(user.Complete("Docs | where input.", 19)).Items {
		found = append(found, [2]string{item.InsertText, item.Detail})
	}
	equal(t, found, [][2]string{{"command", "string"}, {"exit", "dynamic"}, {"['file-path']", "string"}})
	equal(t, must(user.Hover("Docs | where input.exit.code", 25)).Title, "code: long")
}

func TestColumnsWithAnotherNameInTheDatabase(t *testing.T) {
	k := must(kaycue.New(map[string]kaycue.Table{"Calls": {Columns: []kaycue.Column{
		{Name: "level", Type: kaycue.String, Source: "severity"},
		{Name: "ts", Type: kaycue.DateTime, Unit: kaycue.Seconds, Source: "created"},
	}}}))
	user := must(k.ForUser(rules{"Calls": kaycue.Where(kaycue.Equals("level", "error"))}))
	out := must(user.Compile("Calls | where ts > datetime(2024-01-01)", kaycue.Postgres))
	equal(t, out.Columns, []kaycue.Column{{Name: "level", Type: kaycue.String}, {Name: "ts", Type: kaycue.DateTime}})
	if !strings.Contains(out.SQL, `t."severity"`) || !strings.Contains(out.SQL, `t."created"`) {
		t.Error(out.SQL)
	}
	_, err := k.ForUser(rules{"Calls": kaycue.Where(kaycue.Equals("severity", "error"))})
	isConfigError(t, "source in a rule", err)
}

func TestColumnsKeepTheirOptionsInJSON(t *testing.T) {
	column := kaycue.Column{Name: "ts", Type: kaycue.DateTime, Unit: kaycue.Milliseconds, Source: "created"}
	var decoded kaycue.Column
	if err := json.Unmarshal(must(json.Marshal(column)), &decoded); err != nil {
		t.Fatal(err)
	}
	equal(t, decoded, column)
}

func TestZeroValuesReturnErrors(t *testing.T) {
	for _, k := range []*kaycue.KayCue{nil, {}} {
		_, err := k.ForUser(tenant42)
		isConfigError(t, "ForUser", err)
		_, err = k.SessionSetup(kaycue.MySQL)
		isConfigError(t, "SessionSetup", err)
	}
	for _, user := range []*kaycue.UserQueries{nil, {}} {
		_, err := user.Compile("Events", kaycue.Postgres)
		isConfigError(t, "Compile", err)
		_, err = user.Check("Events")
		isConfigError(t, "Check", err)
		_, err = user.Complete("Events", 0)
		isConfigError(t, "Complete", err)
		_, err = user.Hover("Events", 0)
		isConfigError(t, "Hover", err)
	}
	for _, dialect := range []kaycue.Dialect{"", "oracle", "postgres\xff"} {
		_, err := newUser(t, tenant42).Compile("Events", dialect)
		isConfigError(t, "dialect", err)
	}
}

func TestUnusualQueries(t *testing.T) {
	user := newUser(t, tenant42)
	equal(t, must(user.Check("Events | where " + strings.Repeat("(", 60_000)))[0].Code, "limit_exceeded")
	equal(t, must(user.Check(strings.Repeat("x", 1_000_000)))[0].Code, "limit_exceeded")
	equal(t, len(must(user.Check(strings.Repeat("(", 60_000)))) > 0, true)
	equal(t, len(must(user.Check("Events\x00"))) > 0, true)
	other := must(kaycue.New(map[string]kaycue.Table{"Other": {Columns: []kaycue.Column{{Name: "a", Type: kaycue.Long}}}}))
	equal(t, len(must(must(other.ForUser(rules{"Other": kaycue.AllRows()})).Check("Other"))), 0)
	equal(t, len(must(user.Check("Events"))), 0)
}

func TestSessionSetup(t *testing.T) {
	k := must(kaycue.New(schema))
	equal(t, must(k.SessionSetup(kaycue.Postgres)), "SET TIME ZONE 'UTC'")
	equal(t, must(k.SessionSetup(kaycue.MySQL)), "SET time_zone = '+00:00'")
	_, err := k.SessionSetup("")
	isConfigError(t, "empty dialect", err)
}

func TestConcurrentUsers(t *testing.T) {
	k := must(kaycue.New(schema))
	shared := must(k.ForUser(tenant42))
	var group sync.WaitGroup
	for tenant := range int64(32) {
		group.Go(func() {
			for i := range 10 {
				user, err := k.ForUser(rules{"Events": kaycue.Where(kaycue.Equals("tenant", tenant))})
				if err != nil {
					t.Error(err)
					return
				}
				name := fmt.Sprintf("%d-%d", tenant, i)
				out, err := user.Compile("Events | where name == '"+name+"'", kaycue.Postgres)
				if err != nil {
					t.Error(err)
					return
				}
				equal(t, out.Params, []any{tenant, name})
				if out, err = shared.Compile("Events", kaycue.Postgres); err != nil {
					t.Error(err)
					return
				}
				equal(t, out.Params, []any{int64(42)})
			}
		})
	}
	group.Wait()
}

// A KayCue has no Close method, so the garbage collector must free its instances.
func TestUnusedInstancesAreFreed(t *testing.T) {
	heap := func() uint64 {
		var stats runtime.MemStats
		runtime.GC()
		runtime.GC()
		runtime.ReadMemStats(&stats)
		return stats.HeapAlloc
	}
	must(kaycue.New(schema))
	before := heap()
	for range 50 {
		must(kaycue.New(schema))
	}
	// One instance needs more than 1 MiB.
	if after := heap(); after > before+10<<20 {
		t.Errorf("the heap grew from %d to %d bytes", before, after)
	}
}

func BenchmarkCompile(b *testing.B) {
	user := must(must(kaycue.New(schema)).ForUser(tenant42))
	for b.Loop() {
		must(user.Compile("Events | where name == 'a' and v > 1.5 | summarize count() by bin(ts, 1h) | top 10 by count_", kaycue.Postgres))
	}
}

func BenchmarkForUser(b *testing.B) {
	k := must(kaycue.New(schema))
	for b.Loop() {
		must(k.ForUser(tenant42))
	}
}

func BenchmarkNew(b *testing.B) {
	for b.Loop() {
		must(kaycue.New(schema))
	}
}

func TestManyErrorsKeepCorrectPositions(t *testing.T) {
	query := strings.Repeat("é😀$ \xff", 3_000)
	found := must(newUser(t, tenant42).Check(query))
	dollars := 0
	for _, d := range found {
		if query[d.Span.Start:d.Span.End] == "$" {
			dollars++
		}
	}
	equal(t, dollars, 3_000)
}
