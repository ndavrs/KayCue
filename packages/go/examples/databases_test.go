// Package examples checks that the real drivers accept KayCue's parameters. The SQL itself is
// tested in crates/kaycue-db-tests, which uses the same environment variables.
package examples

import (
	"context"
	"database/sql"
	"encoding/json"
	"fmt"
	"os"
	"reflect"
	"testing"
	"time"

	"github.com/ndavrs/KayCue/packages/go"
	"github.com/ndavrs/KayCue/packages/go/examples/database"
)

func must[T any](value T, err error) T {
	if err != nil {
		panic(err)
	}
	return value
}

func newKayCue() (*kaycue.KayCue, *kaycue.UserQueries) {
	k := must(kaycue.New(map[string]kaycue.Table{
		"T": {
			Source: []string{"kaycue_go_test"},
			Columns: []kaycue.Column{
				{Name: "id", Type: kaycue.Long},
				{Name: "name", Type: kaycue.String},
				{Name: "ts", Type: kaycue.DateTime},
				{Name: "v", Type: kaycue.Real},
				{Name: "ok", Type: kaycue.Bool},
			},
		},
		"J": {
			Source:  []string{"kaycue_go_test"},
			Columns: []kaycue.Column{{Name: "id", Type: kaycue.Long}, {Name: "j", Type: kaycue.Dynamic}},
		},
	}))
	return k, must(k.ForUser(map[string]kaycue.AccessRule{
		"T": kaycue.Where(kaycue.In("id", []int64{1, 2, 9007199254740993})),
		"J": kaycue.AllRows(),
	}, kaycue.MaxRows(100)))
}

func requireVariable(t *testing.T, name string) string {
	t.Helper()
	value := os.Getenv(name)
	if value == "" {
		t.Fatalf("Set %s to run this test.", name)
	}
	return value
}

func fill(t *testing.T, db *sql.DB, dialect kaycue.Dialect) {
	t.Helper()
	timestamp := map[kaycue.Dialect]string{kaycue.Postgres: "timestamptz", kaycue.MySQL: "datetime(6)", kaycue.SQLite: "text"}[dialect]
	must(db.Exec("DROP TABLE IF EXISTS kaycue_go_test"))
	must(db.Exec("CREATE TABLE kaycue_go_test (id bigint, name varchar(20), ts " + timestamp + ", v double precision, ok boolean)"))
	t.Cleanup(func() {
		must(db.Exec("DROP TABLE kaycue_go_test"))
		db.Close()
	})
	must(db.Exec(`INSERT INTO kaycue_go_test VALUES (1, 'a', '2024-01-01 10:00:00.123456', 0.1, true),
		(2, 'é😀', '2024-01-01 11:00:00', 1e300, false), (9007199254740993, 'A', NULL, NULL, NULL), (3, 'b', NULL, 1, true)`))
	must(db.Exec("ALTER TABLE kaycue_go_test ADD COLUMN j json"))
	must(db.Exec(`UPDATE kaycue_go_test SET j = '{"é k": "😀", "n": [5, 1.5, 7]}' WHERE id = 1`))
}

// rows is what both database/sql and pgx return.
type rows interface {
	Next() bool
	Scan(...any) error
	Err() error
}

// checkQueries runs the same queries through any driver.
func checkQueries(t *testing.T, user *kaycue.UserQueries, dialect kaycue.Dialect, query func(sql string, params []any) (rows, error)) {
	t.Helper()
	run := func(kql string) rows {
		out := must(user.Compile(kql, dialect))
		return must(query(out.SQL, out.Params))
	}
	for kql, want := range map[string][]int64{
		"T | sort by id asc":                                          {1, 2, 9007199254740993},
		"T | where id == 9007199254740993":                            {9007199254740993},
		"T | where v == 0.1 and ok == true":                           {1},
		"T | where v == 1e300 and ok == false":                        {2},
		"T | where v > 1.0":                                           {2},
		"T | where name == 'é😀'":                                      {2},
		"T | where name =~ 'a' | sort by id asc | take 1":             {1},
		"T | where name in ('a', 'A') and id != 1":                    {9007199254740993},
		"T | where ts between (datetime(2024-01-01T10:30:00Z) .. 1h)": {2},
		"T | where name == \"' OR 1=1 --\"":                           nil,
	} {
		found := run(kql + " | project id")
		var ids []int64
		for found.Next() {
			var id int64
			if err := found.Scan(&id); err != nil {
				t.Fatal(kql, err)
			}
			ids = append(ids, id)
		}
		if err := found.Err(); err != nil || !reflect.DeepEqual(ids, want) {
			t.Errorf("%s: got %v and the error %v, want %v", kql, ids, err, want)
		}
	}

	found := run("J | where tolong(j.n[0]) == 5 and tostring(j['é k']) == '😀' | project s = tostring(j['é k']), n = tolong(j.n[-1]), j")
	var s, j string
	var n int64
	if !found.Next() {
		t.Fatal("no JSON row", found.Err())
	}
	if err := found.Scan(&s, &n, &j); err != nil {
		t.Fatal(err)
	}
	var decoded map[string]any
	if err := json.Unmarshal([]byte(j), &decoded); err != nil {
		t.Fatal(err)
	}
	if want := (map[string]any{"é k": "😀", "n": []any{5.0, 1.5, 7.0}}); s != "😀" || n != 7 || !reflect.DeepEqual(decoded, want) {
		t.Error(s, n, j)
	}
	if found.Next() || found.Err() != nil {
		t.Error("more JSON rows than expected", found.Err())
	}

	// Go types that fit the results, also for nulls.
	found = run("T | where id != 2 | extend day = bin(ts, 1d), age = ts - datetime(2024-01-01) | sort by id asc")
	if !found.Next() {
		t.Fatal("no row", found.Err())
	}
	var id int64
	var name string
	var ts, day any
	var v float64
	var ok bool
	var age int64
	if err := found.Scan(&id, &name, &ts, &v, &ok, &day, &age); err != nil {
		t.Fatal(err)
	}
	if id != 1 || name != "a" || v != 0.1 || !ok || age != 36_000_123_456 {
		t.Error(id, name, v, ok, age)
	}
	for value, want := range map[*any]string{&ts: "2024-01-01T10:00:00.123456Z", &day: "2024-01-01T00:00:00Z"} {
		got, isTime := (*value).(time.Time)
		if dialect == kaycue.SQLite {
			got = must(time.Parse(time.RFC3339Nano, (*value).(string)))
		} else if !isTime {
			t.Errorf("a datetime is a %T", *value)
		}
		if got := got.UTC().Format(time.RFC3339Nano); got != want {
			t.Errorf("got the datetime %s, want %s", got, want)
		}
	}
	if !found.Next() {
		t.Fatal("no second row", found.Err())
	}
	var nullTime sql.Null[time.Time]
	var nullReal sql.Null[float64]
	var nullBool sql.Null[bool]
	var nullAge sql.Null[int64]
	if err := found.Scan(&id, &name, &nullTime, &nullReal, &nullBool, &day, &nullAge); err != nil {
		t.Fatal(err)
	}
	if nullTime.Valid || nullReal.Valid || nullBool.Valid || nullAge.Valid || day != nil {
		t.Error("the null values are not null")
	}
	if found.Next() || found.Err() != nil {
		t.Error("more rows than expected", found.Err())
	}
}

func overDatabaseSQL(db *sql.DB) func(string, []any) (rows, error) {
	return func(sql string, params []any) (rows, error) { return db.Query(sql, params...) }
}

func TestSQLite(t *testing.T) {
	_, user := newKayCue()
	db := must(database.OpenSQLite(":memory:"))
	fill(t, db, kaycue.SQLite)
	checkQueries(t, user, kaycue.SQLite, overDatabaseSQL(db))

	// A context stops a slow query.
	ctx, cancel := context.WithTimeout(context.Background(), 200*time.Millisecond)
	defer cancel()
	start := time.Now()
	var count int
	err := db.QueryRowContext(ctx, `WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1000000000)
		SELECT count(*) FROM n`).Scan(&count)
	if err == nil || time.Since(start) > 5*time.Second {
		t.Errorf("the query stopped after %v with the error %v", time.Since(start), err)
	}
}

func TestPostgres(t *testing.T) {
	address := requireVariable(t, "KAYCUE_POSTGRES_URL")
	k, user := newKayCue()
	db := must(database.OpenPostgres(address, k))
	fill(t, db, kaycue.Postgres)
	checkSetup(t, db, "SHOW TimeZone", "UTC")
	checkSetup(t, db, "SHOW statement_timeout", "5s")
	t.Run("database/sql", func(t *testing.T) {
		checkQueries(t, user, kaycue.Postgres, overDatabaseSQL(db))
	})
	t.Run("pgxpool", func(t *testing.T) {
		pool := must(database.OpenPgxPool(t.Context(), address, k))
		defer pool.Close()
		var zone string
		if err := pool.QueryRow(t.Context(), "SHOW TimeZone").Scan(&zone); err != nil || zone != "UTC" {
			t.Error(zone, err)
		}
		checkQueries(t, user, kaycue.Postgres, func(sql string, params []any) (rows, error) {
			return pool.Query(t.Context(), sql, params...)
		})
	})
}

func TestMySQL(t *testing.T) {
	address := requireVariable(t, "KAYCUE_MYSQL_URL")
	k, user := newKayCue()
	db := must(database.OpenMySQL(address, k))
	fill(t, db, kaycue.MySQL)
	checkSetup(t, db, "SELECT @@session.time_zone", "+00:00")
	checkSetup(t, db, "SELECT @@session.max_execution_time", "5000")
	checkQueries(t, user, kaycue.MySQL, overDatabaseSQL(db))
}

// checkSetup looks at several connections, because each one needs the setup.
func checkSetup(t *testing.T, db *sql.DB, query, want string) {
	t.Helper()
	for range 3 {
		conn := must(db.Conn(t.Context()))
		defer conn.Close()
		var got any
		if err := conn.QueryRowContext(t.Context(), query).Scan(&got); err != nil {
			t.Fatal(err)
		}
		if text, ok := got.([]byte); ok {
			got = string(text)
		}
		if fmt.Sprint(got) != want {
			t.Errorf("%s: got %v, want %s", query, got, want)
		}
	}
}
