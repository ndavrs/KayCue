// Package kaycue lets an application's users query its database in Kusto Query Language (KQL).
//
// It translates KQL into parameterized SQL for Postgres, MySQL, or SQLite, and the application
// runs that SQL with its own database driver. Create one [KayCue] when the application starts,
// and call [KayCue.ForUser] for each request.
//
// All types in this package are safe for concurrent use.
package kaycue

import (
	"fmt"
	"maps"
	"math"
	"slices"
	"strings"
	"unicode/utf8"
)

//go:generate go run ./internal/copydist

// Dialect names the kind of database that runs the SQL.
type Dialect string

const (
	Postgres Dialect = "postgres"
	MySQL    Dialect = "mysql"
	SQLite   Dialect = "sqlite"
)

// ColumnType is the KQL type of a column.
type ColumnType string

const (
	Bool     ColumnType = "bool"
	Long     ColumnType = "long"
	Real     ColumnType = "real"
	String   ColumnType = "string"
	DateTime ColumnType = "datetime"
	// Timespan is a duration. A table column of this type needs a [Column.Unit]. In results, it is
	// always a whole number of microseconds.
	Timespan ColumnType = "timespan"
	// Dynamic is a JSON value. Results contain it as JSON text.
	Dynamic ColumnType = "dynamic"
)

// TimeUnit is the unit of a datetime or timespan that the database stores as an integer.
type TimeUnit string

const (
	Seconds      TimeUnit = "seconds"
	Milliseconds TimeUnit = "milliseconds"
	Microseconds TimeUnit = "microseconds"
)

// Storage is a form in which the database stores the values of a column.
type Storage string

// Text stores a [Bool] as the text "true" or "false".
const Text Storage = "text"

// Column is a table column, or a column in the result of a query.
type Column struct {
	// Name is the name in KQL. Without a Source, the name of a table column must match the database exactly.
	Name string     `json:"name"`
	Type ColumnType `json:"type"`
	// Unit means that the database stores a [DateTime] or [Timespan] column as an integer number of
	// units. For a DateTime, the number counts from 1970-01-01 UTC. If it is empty, the column has the
	// database's own type. It is always empty in the result of a query.
	Unit TimeUnit `json:"unit,omitempty"`
	// Storage means that the database stores the column in another form, such as a [Bool] as [Text]. If
	// it is empty, the column has the database's own type. It is always empty in the result of a query.
	Storage Storage `json:"storage,omitempty"`
	// Source is the name of a table column in the database, if it differs from Name. Access rules
	// always use Name. It is always empty in the result of a query.
	Source string `json:"source,omitempty"`
}

// Table describes one table that users can query.
type Table struct {
	// Source is the name in the database, such as {"public", "events"}. If it is nil, it is
	// the table's KQL name.
	Source []string
	// Columns lists the columns in the order in which results show them.
	Columns []Column
	// Paths lists paths inside the Dynamic columns. It can be nil.
	Paths []KnownPath
	// Key is the KQL name of the column that identifies a row, such as "id". Results then have its
	// value for every row, even if the query drops the column. An access rule cannot hide it. It can be
	// empty.
	Key string
}

// KnownPath describes a path that the values of a [Dynamic] column usually have. It only helps
// [UserQueries.Complete] and [UserQueries.Hover], and changes no query.
type KnownPath struct {
	// Column is the KQL name of the column.
	Column string
	// Path is written as in a query, but without the column, such as "exit.code" or
	// "items[0].id". An index stands for every element.
	Path string
	Type ColumnType
}

// ConfigError means that the application made a mistake in the schema, the access rules, or
// the dialect. Do not show it to users.
type ConfigError struct {
	message string
}

func (e *ConfigError) Error() string { return e.message }

func configErrorf(format string, args ...any) error {
	return &ConfigError{fmt.Sprintf(format, args...)}
}

// KQLError means that the user's query has errors.
type KQLError struct {
	// Diagnostics has at least one element.
	Diagnostics []Diagnostic
}

func (e *KQLError) Error() string {
	messages := make([]string, len(e.Diagnostics))
	for i, d := range e.Diagnostics {
		messages[i] = d.Message
	}
	return strings.Join(messages, "\n")
}

// Span is a range of byte offsets in the query, so its text is query[span.Start:span.End].
// Editors in a browser count differently. Convert the offsets for them with [UTF16Offset].
type Span struct {
	Start int `json:"start"`
	End   int `json:"end"`
}

// Diagnostic describes one error in a query.
type Diagnostic struct {
	// Code is a stable identifier, such as "unknown_column".
	Code string `json:"code"`
	// Message is an explanation for the person who wrote the query.
	Message string `json:"message"`
	Span    Span   `json:"span"`
}

// CompiledQuery is a query that is ready to run.
type CompiledQuery struct {
	SQL string
	// Params holds the values to bind, in order. Each one is an int64, float64, string, or bool.
	Params []any
	// Columns describes the result.
	Columns []Column
	// Key is the column that identifies the table row behind each result row. The database returns it as
	// one more column after Columns, and the user did not ask for it, so do not show it. Its name can
	// differ between queries. It is nil if the table has no Key, and after summarize, distinct, and count.
	Key *Column
}

// CompletionItem is one suggestion.
type CompletionItem struct {
	Label string `json:"label"`
	// InsertText is the text to insert, which has quotes if the name needs them.
	InsertText string `json:"insertText"`
	// Kind is "table", "column", "operator", "function", "aggregate", or "keyword".
	Kind          string `json:"kind"`
	Detail        string `json:"detail"`
	Documentation string `json:"documentation"`
}

// Completions holds the suggestions for one position in a query.
type Completions struct {
	// Replace is the text that the chosen item replaces.
	Replace Span             `json:"replace"`
	Items   []CompletionItem `json:"items"`
}

// Hover describes a word in a query.
type Hover struct {
	Span          Span   `json:"span"`
	Title         string `json:"title"`
	Documentation string `json:"documentation"`
}

// KayCue holds the schema. Create it with [New] when the application starts, and reuse it.
type KayCue struct {
	pool *pool
}

// New checks the schema and creates a KayCue. The keys of tables are the names that users
// write in KQL. A mistake in the schema returns a [*ConfigError].
func New(tables map[string]Table) (*KayCue, error) {
	if tables == nil {
		return nil, configErrorf("The tables are nil.")
	}
	type wireTable struct {
		Name    string   `json:"name"`
		Source  []string `json:"source"`
		Columns [][]any  `json:"columns"`
		Key     string   `json:"key,omitempty"`
	}
	wire := []wireTable{}
	for _, name := range slices.Sorted(maps.Keys(tables)) {
		table := wireTable{name, tables[name].Source, [][]any{}, tables[name].Key}
		if table.Source == nil {
			table.Source = []string{name}
		}
		texts := append([]string{name, table.Key}, table.Source...)
		for _, c := range tables[name].Columns {
			column := []any{c.Name, c.Type}
			options := message{}
			if c.Unit != "" {
				options["unit"] = c.Unit
			}
			if c.Storage != "" {
				options["storage"] = c.Storage
			}
			if c.Source != "" {
				options["source"] = c.Source
			}
			paths := [][2]string{}
			for _, p := range tables[name].Paths {
				if p.Column == c.Name {
					paths = append(paths, [2]string{p.Path, string(p.Type)})
				}
			}
			if len(paths) > 0 {
				options["paths"] = paths
			}
			if len(options) > 0 {
				column = append(column, options)
			}
			table.Columns = append(table.Columns, column)
			texts = append(texts, c.Name, string(c.Type), string(c.Unit), string(c.Storage), c.Source)
		}
		for _, p := range tables[name].Paths {
			if !slices.ContainsFunc(tables[name].Columns, func(c Column) bool { return c.Name == p.Column }) {
				return nil, configErrorf("The table '%s' has a path for the unknown column '%s'.", name, p.Column)
			}
			texts = append(texts, p.Path, string(p.Type))
		}
		if err := checkText(texts...); err != nil {
			return nil, err
		}
		wire = append(wire, table)
	}
	pool, err := newPool(message{"method": "setSchema", "tables": wire})
	if err != nil {
		return nil, err
	}
	return &KayCue{pool}, nil
}

// checkText rejects invalid UTF-8. JSON cannot hold it, and replacing the invalid bytes could
// make a name or a row filter match something else.
func checkText(texts ...string) error {
	for _, text := range texts {
		if !utf8.ValidString(text) {
			return configErrorf("The text %q is not valid UTF-8.", text)
		}
	}
	return nil
}

func (k *KayCue) call(request message) (*response, error) {
	if k == nil || k.pool == nil {
		return nil, configErrorf("Create the KayCue with New.")
	}
	return k.pool.call(request)
}

// SessionSetup returns the statement that must run once on each new database connection. For
// SQLite, it does nothing.
func (k *KayCue) SessionSetup(dialect Dialect) (string, error) {
	r, err := k.call(message{"method": "sessionSetup", "dialect": dialect})
	if err != nil {
		return "", err
	}
	return r.SQL, nil
}

// UserOption is an optional setting for [KayCue.ForUser].
type UserOption func(*UserQueries) error

// MaxRows sets the most rows that any query can return. Without this option, there is no limit.
func MaxRows(n int) UserOption {
	return func(u *UserQueries) error {
		if n < 0 || int64(n) > math.MaxUint32 {
			return configErrorf("MaxRows must be from 0 to %d, but it is %d.", uint32(math.MaxUint32), n)
		}
		u.maxRows = &n
		return nil
	}
}

// ForUser applies one user's access rules, which it copies. The keys of rules are table names.
// Every table without a rule looks as if it does not exist. A mistake in a rule returns a
// [*ConfigError]. This is cheap enough to call for each request.
func (k *KayCue) ForUser(rules map[string]AccessRule, options ...UserOption) (*UserQueries, error) {
	access, err := encodeAccess(rules)
	if err != nil {
		return nil, err
	}
	user := &UserQueries{kaycue: k, access: access}
	for _, option := range options {
		if option == nil {
			return nil, configErrorf("A user option is nil.")
		}
		if err := option(user); err != nil {
			return nil, err
		}
	}
	if _, err := k.call(message{"method": "checkAccess", "access": access}); err != nil {
		return nil, err
	}
	return user, nil
}

// UserQueries translates and analyzes the queries of one user. [KayCue.ForUser] creates it.
//
// If a query contains invalid UTF-8, each invalid byte counts as the character U+FFFD.
type UserQueries struct {
	kaycue *KayCue
	// The rules as JSON, so that nothing can change them.
	access  rawJSON
	maxRows *int
}

func (u *UserQueries) call(method, query string, fields message) (*response, error) {
	if u == nil || u.kaycue == nil {
		return nil, configErrorf("Create the UserQueries with ForUser.")
	}
	request := message{"method": method, "access": u.access, "query": wellFormed(query)}
	maps.Copy(request, fields)
	return u.kaycue.call(request)
}

// Compile translates a query. It returns a [*KQLError] if the query has errors.
func (u *UserQueries) Compile(query string, dialect Dialect) (*CompiledQuery, error) {
	fields := message{"dialect": dialect}
	if u != nil {
		fields["maxRows"] = u.maxRows
	}
	r, err := u.call("compile", query, fields)
	if err != nil {
		return nil, err
	}
	if len(r.Diagnostics) > 0 {
		return nil, &KQLError{fromWire(query, r.Diagnostics)}
	}
	return &CompiledQuery{r.SQL, r.Params, r.Columns, r.Key}, nil
}

// Check returns the errors in a query, or an empty slice.
func (u *UserQueries) Check(query string) ([]Diagnostic, error) {
	r, err := u.call("check", query, nil)
	if err != nil {
		return nil, err
	}
	return fromWire(query, r.Diagnostics), nil
}

// Complete suggests what can be typed at a byte offset in the query.
func (u *UserQueries) Complete(query string, offset int) (*Completions, error) {
	r, err := u.callAt("complete", query, offset)
	if err != nil {
		return nil, err
	}
	return &Completions{r.Replace.fromWire(query), r.Items}, nil
}

// Hover describes the word at a byte offset in the query. It returns nil if there is nothing
// to describe.
func (u *UserQueries) Hover(query string, offset int) (*Hover, error) {
	r, err := u.callAt("hover", query, offset)
	if err != nil || r.Hover == nil {
		return nil, err
	}
	r.Hover.Span = r.Hover.Span.fromWire(query)
	return r.Hover, nil
}

func (u *UserQueries) callAt(method, query string, offset int) (*response, error) {
	if offset < 0 {
		return nil, fmt.Errorf("the offset must not be negative, but it is %d", offset)
	}
	return u.call(method, query, message{"offset": UTF16Offset(query, offset)})
}

func fromWire(query string, diagnostics []Diagnostic) []Diagnostic {
	// A query can have an error at every character, so this must not read the whole query for each
	// one. Most errors are in order, so the next position is usually shortly after the last one.
	var lastByte, lastUnit int
	convert := func(unit int) int {
		if unit < lastUnit {
			lastByte, lastUnit = 0, 0
		}
		rest := query[lastByte:]
		next := ByteOffset(rest, unit-lastUnit)
		lastUnit += UTF16Offset(rest[:next], next)
		lastByte += next
		return lastByte
	}
	for i, d := range diagnostics {
		diagnostics[i].Span = Span{convert(d.Span.Start), convert(d.Span.End)}
	}
	return diagnostics
}

func (s Span) fromWire(query string) Span {
	return Span{ByteOffset(query, s.Start), ByteOffset(query, s.End)}
}
