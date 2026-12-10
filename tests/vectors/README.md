# Golden test vectors

Each `<name>.luau` is linted with `<name>.toml` as configuration when that file
exists (otherwise defaults), and the result must equal `<name>.expected.json`:

```json
{
  "handlers": 3,
  "unresolved_handlers": 0,
  "findings": [
    { "rule": "RL001", "line": 6, "column": 17, "level": "warning", "param": "name" }
  ]
}
```

* `line` and `column` are 1-based; columns count Unicode code points.
* `findings` are sorted by line, column, rule.
* `param` is the client argument name, or `null` for handler/file-level rules.

The files are plain data so that ports or other tools can reuse them.
Regenerate after an intentional behaviour change with
`REMOTELINT_BLESS=1 cargo test --test golden` and review the diff.

## Place and model files

`places/<name>.rbxlx` / `.rbxmx` are hand-written XML place/model files.
`tests/places.rs` lints each one as is and after converting it to the binary
format (`.rbxl` / `.rbxm`) with rbx_binary; both must give
`places/<name>.expected.json`: every script with its instance path, class
and role (`server`, `client`, `vendor`), the scan counts, the findings with
their `instance`, and the scripts that failed to parse.

