package kaycue_test

// Runs the cases that every language wrapper shares through this package's public API.
// Each case is a message to the core and its response, as described in PROTOCOL.md.

import (
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"strconv"
	"testing"

	"github.com/ndavrs/KayCue/packages/go"
)

type wireTable struct {
	Name    string
	Source  []string
	Columns [][]any
	Key     string
}

type wireRule struct {
	Table string
	Rows  json.RawMessage
	Hide  []string
}

type request struct {
	Method  string
	Tables  []wireTable
	Access  []wireRule
	MaxRows *int
	Query   string
	Dialect kaycue.Dialect
	Offset  int
}

func toSchema(tables []wireTable) map[string]kaycue.Table {
	schema := map[string]kaycue.Table{}
	for _, table := range tables {
		columns := []kaycue.Column{}
		var paths []kaycue.KnownPath
		for _, c := range table.Columns {
			column := kaycue.Column{Name: c[0].(string), Type: kaycue.ColumnType(c[1].(string))}
			if len(c) == 3 {
				options := c[2].(map[string]any)
				unit, _ := options["unit"].(string)
				column.Unit = kaycue.TimeUnit(unit)
				storage, _ := options["storage"].(string)
				column.Storage = kaycue.Storage(storage)
				column.Source, _ = options["source"].(string)
				pairs, _ := options["paths"].([]any)
				for _, pair := range pairs {
					p := pair.([]any)
					paths = append(paths, kaycue.KnownPath{Column: column.Name, Path: p[0].(string), Type: kaycue.ColumnType(p[1].(string))})
				}
			}
			columns = append(columns, column)
		}
		schema[table.Name] = kaycue.Table{Source: table.Source, Columns: columns, Paths: paths, Key: table.Key}
	}
	return schema
}

func toValue(wire map[string]any) any {
	if text, ok := wire["bigInt"].(string); ok {
		if value, err := strconv.ParseInt(text, 10, 64); err == nil {
			return value
		}
		return must(strconv.ParseUint(text, 10, 64))
	}
	for _, value := range wire {
		return value
	}
	panic("empty value")
}

func toRule(rule wireRule) kaycue.AccessRule {
	if string(rule.Rows) == `"all"` {
		return kaycue.AllRows().Hide(rule.Hide...)
	}
	var rows struct {
		Where []struct {
			Column string
			Test   struct {
				Equals map[string]any
				In     []map[string]any
			}
		}
	}
	if err := json.Unmarshal(rule.Rows, &rows); err != nil {
		panic(err)
	}
	conditions := []kaycue.Condition{}
	for _, c := range rows.Where {
		if c.Test.Equals != nil {
			conditions = append(conditions, kaycue.Equals(c.Column, toValue(c.Test.Equals)))
			continue
		}
		values := []any{}
		for _, value := range c.Test.In {
			values = append(values, toValue(value))
		}
		conditions = append(conditions, kaycue.In(c.Column, values))
	}
	return kaycue.Where(conditions...).Hide(rule.Hide...)
}

// send returns the response as the core would write it.
func send(shared *kaycue.KayCue, r request) (map[string]any, error) {
	switch r.Method {
	case "setSchema":
		_, err := kaycue.New(toSchema(r.Tables))
		return map[string]any{}, err
	case "sessionSetup":
		sql, err := shared.SessionSetup(r.Dialect)
		return map[string]any{"sql": sql}, err
	}
	access := rules{}
	for _, rule := range r.Access {
		access[rule.Table] = toRule(rule)
	}
	options := []kaycue.UserOption{}
	if r.MaxRows != nil {
		options = append(options, kaycue.MaxRows(*r.MaxRows))
	}
	user, err := shared.ForUser(access, options...)
	if err != nil {
		return nil, err
	}
	// The cases count positions in UTF-16 units.
	span := func(s kaycue.Span) kaycue.Span {
		return kaycue.Span{Start: kaycue.UTF16Offset(r.Query, s.Start), End: kaycue.UTF16Offset(r.Query, s.End)}
	}
	diagnostics := func(found []kaycue.Diagnostic) map[string]any {
		for i := range found {
			found[i].Span = span(found[i].Span)
		}
		return map[string]any{"diagnostics": found}
	}
	offset := kaycue.ByteOffset(r.Query, r.Offset)
	switch r.Method {
	case "checkAccess":
		return map[string]any{}, nil
	case "compile":
		out, err := user.Compile(r.Query, r.Dialect)
		if kqlError := (*kaycue.KQLError)(nil); errors.As(err, &kqlError) {
			return diagnostics(kqlError.Diagnostics), nil
		}
		if err != nil {
			return nil, err
		}
		params := []any{}
		for _, p := range out.Params {
			if integer, ok := p.(int64); ok {
				p = map[string]string{"bigInt": strconv.FormatInt(integer, 10)}
			}
			params = append(params, p)
		}
		return map[string]any{"sql": out.SQL, "params": params, "columns": out.Columns, "key": out.Key}, nil
	case "check":
		found, err := user.Check(r.Query)
		return diagnostics(found), err
	case "complete":
		found, err := user.Complete(r.Query, offset)
		if err != nil {
			return nil, err
		}
		return map[string]any{"replace": span(found.Replace), "items": found.Items}, nil
	case "hover":
		hover, err := user.Hover(r.Query, offset)
		if hover != nil {
			hover.Span = span(hover.Span)
		}
		return map[string]any{"hover": hover}, err
	}
	return nil, fmt.Errorf("this test does not support the method '%s'", r.Method)
}

func TestSharedCases(t *testing.T) {
	var file struct {
		Tables []wireTable
		Cases  []struct {
			Name     string
			Request  request
			Response map[string]any
		}
	}
	data, err := os.ReadFile("../../crates/kaycue-wasm/cases.json")
	if err != nil {
		t.Fatal(err)
	}
	if err := json.Unmarshal(data, &file); err != nil {
		t.Fatal(err)
	}
	if len(file.Cases) == 0 {
		t.Fatal("there are no cases")
	}
	shared := must(kaycue.New(toSchema(file.Tables)))
	for _, c := range file.Cases {
		t.Run(c.Name, func(t *testing.T) {
			switch c.Name {
			case "rejects an unknown column option":
				t.Skip("a Column has only the fields that exist")
			case "rejects an empty column source":
				t.Skip("an empty Source means the default")
			}
			response, err := send(shared, c.Request)
			if message, ok := c.Response["configError"]; ok {
				isConfigError(t, c.Name, err)
				// The wrapper finds this mistake before the core does.
				if c.Name != "rejects a filter without conditions" {
					equal(t, err.Error(), message)
				}
				return
			}
			if err != nil {
				t.Fatal(err)
			}
			// Compare both as decoded JSON.
			var got map[string]any
			if err := json.Unmarshal(must(json.Marshal(response)), &got); err != nil {
				t.Fatal(err)
			}
			equal(t, got, c.Response)
		})
	}
}
