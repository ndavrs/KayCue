package kaycue

import (
	"bytes"
	"context"
	"errors"
	"testing"
)

// After a WebAssembly failure, the instance must not be used again.
func TestRecoversFromWebAssemblyFailures(t *testing.T) {
	k, err := New(map[string]Table{"T": {Columns: []Column{{Name: "a", Type: Long}}}})
	if err != nil {
		t.Fatal(err)
	}
	user, err := k.ForUser(map[string]AccessRule{"T": Where(Equals("a", 42))})
	if err != nil {
		t.Fatal(err)
	}
	for name, damage := range map[string]func(){
		"closed instance": func() {
			instance := <-k.pool.idle
			instance.Close(context.Background())
			k.pool.idle <- instance
		},
		"damaged memory": func() {
			instance := <-k.pool.idle
			memory := instance.Memory()
			memory.Write(0, bytes.Repeat([]byte{0xff}, int(memory.Size())))
			k.pool.idle <- instance
		},
	} {
		damage()
		_, err := user.Compile("T", Postgres)
		if err == nil {
			t.Fatalf("%s: the call must fail", name)
		}
		if configError := (*ConfigError)(nil); errors.As(err, &configError) {
			t.Errorf("%s: this is not a mistake of the application: %v", name, err)
		}
		if len(k.pool.idle) != 0 {
			t.Errorf("%s: the instance is still in use", name)
		}
		out, err := user.Compile("T", Postgres)
		if err != nil || len(out.Params) != 1 || out.Params[0] != int64(42) {
			t.Errorf("%s: got %v and %v after the failure", name, out, err)
		}
	}
}

func TestRejectsUnknownParameters(t *testing.T) {
	for _, data := range []string{`[null]`, `[{}]`, `[{"bigInt": 1}]`, `[{"bigInt": "x"}]`, `[[]]`} {
		if err := new(params).UnmarshalJSON([]byte(data)); err == nil {
			t.Errorf("%s must be an error", data)
		}
	}
}
