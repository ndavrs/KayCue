package kaycue

import (
	"context"
	_ "embed"
	"encoding/json"
	"errors"
	"fmt"
	"runtime"
	"strconv"

	"github.com/tetratelabs/wazero"
	"github.com/tetratelabs/wazero/api"
)

// The messages are described in crates/kaycue-wasm/PROTOCOL.md.
type (
	message = map[string]any
	rawJSON = json.RawMessage
)

// response holds the fields of every kind of response.
type response struct {
	ConfigError *string          `json:"configError"`
	SQL         string           `json:"sql"`
	Params      params           `json:"params"`
	Columns     []Column         `json:"columns"`
	Key         *Column          `json:"key"`
	Diagnostics []Diagnostic     `json:"diagnostics"`
	Replace     Span             `json:"replace"`
	Items       []CompletionItem `json:"items"`
	Hover       *Hover           `json:"hover"`
}

type params []any

func (p *params) UnmarshalJSON(data []byte) error {
	var values []any
	if err := json.Unmarshal(data, &values); err != nil {
		return err
	}
	for i, value := range values {
		switch value := value.(type) {
		case bool, string, float64:
		case message:
			// Integers are text, so that they keep all their digits.
			text, _ := value["bigInt"].(string)
			integer, err := strconv.ParseInt(text, 10, 64)
			if err != nil {
				return err
			}
			values[i] = integer
		default:
			return fmt.Errorf("unknown parameter %v", value)
		}
	}
	*p = values
	return nil
}

//go:embed kaycue.wasm
var wasmFile []byte

// Compiling the WebAssembly file is slow, so all pools share the result.
var compilationCache = wazero.NewCompilationCache()

// pool holds WebAssembly instances that have the same schema. An instance can handle only one
// message at a time, so each call takes one that is idle, or starts another. Calls only use the
// CPU, so more instances than CPUs would not help. Beyond that number, calls wait.
//
// Nothing here needs to be closed, because the instances use only memory that Go manages.
type pool struct {
	runtime   wazero.Runtime
	module    wazero.CompiledModule
	setSchema message
	// Holds one element for each call that is in progress.
	busy chan struct{}
	idle chan api.Module
}

func newPool(setSchema message) (*pool, error) {
	ctx := context.Background()
	limit := runtime.GOMAXPROCS(0)
	p := &pool{
		runtime:   wazero.NewRuntimeWithConfig(ctx, wazero.NewRuntimeConfig().WithCompilationCache(compilationCache)),
		setSchema: setSchema,
		busy:      make(chan struct{}, limit),
		idle:      make(chan api.Module, limit),
	}
	var err error
	if p.module, err = p.runtime.CompileModule(ctx, wasmFile); err != nil {
		return nil, err
	}
	instance, err := p.start()
	if err != nil {
		return nil, err
	}
	p.idle <- instance
	return p, nil
}

func (p *pool) start() (api.Module, error) {
	// The empty name allows several instances of the same module.
	instance, err := p.runtime.InstantiateModule(context.Background(), p.module, wazero.NewModuleConfig().WithName(""))
	if err != nil {
		return nil, err
	}
	r, err := send(instance, p.setSchema)
	if err == nil && r.ConfigError != nil {
		err = &ConfigError{*r.ConfigError}
	}
	if err != nil {
		instance.Close(context.Background())
		return nil, err
	}
	return instance, nil
}

func (p *pool) call(request message) (*response, error) {
	p.busy <- struct{}{}
	defer func() { <-p.busy }()
	var instance api.Module
	select {
	case instance = <-p.idle:
	default:
		var err error
		if instance, err = p.start(); err != nil {
			return nil, err
		}
	}
	r, err := send(instance, request)
	if err != nil {
		// The state of the instance is unknown, so it must not be used again.
		instance.Close(context.Background())
		return nil, err
	}
	p.idle <- instance
	if r.ConfigError != nil {
		return nil, &ConfigError{*r.ConfigError}
	}
	return r, nil
}

// send exchanges one message with an instance.
func send(instance api.Module, request message) (*response, error) {
	data, err := json.Marshal(request)
	if err != nil {
		return nil, err
	}
	address, err := invoke(instance, "kaycue_reserve", uint64(len(data)))
	if err != nil {
		return nil, err
	}
	if !instance.Memory().Write(address, data) {
		return nil, errors.New("kaycue: the request does not fit in the WebAssembly memory")
	}
	length, err := invoke(instance, "kaycue_call")
	if err != nil {
		return nil, err
	}
	if address, err = invoke(instance, "kaycue_response"); err != nil {
		return nil, err
	}
	result, ok := instance.Memory().Read(address, length)
	if !ok {
		return nil, errors.New("kaycue: the response is outside the WebAssembly memory")
	}
	// Decoding copies the result, which the next call overwrites.
	r := new(response)
	if err := json.Unmarshal(result, r); err != nil {
		return nil, fmt.Errorf("kaycue: the response is not valid: %w", err)
	}
	return r, nil
}

func invoke(instance api.Module, name string, args ...uint64) (uint32, error) {
	results, err := instance.ExportedFunction(name).Call(context.Background(), args...)
	if err != nil {
		return 0, fmt.Errorf("kaycue: the WebAssembly call failed: %w", err)
	}
	return api.DecodeU32(results[0]), nil
}
