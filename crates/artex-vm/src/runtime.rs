//! Lua 5.1 runtime template source and deterministic binary-blob embedding.

/// Placeholder token inside the template's quoted byte-string literal.
pub const BYTECODE_PLACEHOLDER: &str = "__ARTEX_BYTECODE_BYTES__";

/// The complete Lua 5.1 runtime template (bootstrap, loader, frame helpers
/// and the milestone 4.3 execution subset).
pub const RUNTIME_TEMPLATE: &str = include_str!("runtime.lua");

/// Escape arbitrary bytes as Lua 5.1 decimal escapes inside a quoted literal.
/// Every byte is emitted as exactly three digits so following digits cannot be
/// absorbed into the escape.
pub fn escape_lua_string(blob: &[u8]) -> String {
    let mut out = String::with_capacity(blob.len() * 4);
    for byte in blob {
        out.push('\\');
        out.push(char::from(b'0' + (byte / 100)));
        out.push(char::from(b'0' + ((byte / 10) % 10)));
        out.push(char::from(b'0' + (byte % 10)));
    }
    out
}

/// Embed a bytecode blob into the template at the placeholder literal.
pub fn compose_runtime_with_blob(blob: &[u8]) -> String {
    let escaped = escape_lua_string(blob);
    let mut replaced = false;
    let mut out = String::with_capacity(RUNTIME_TEMPLATE.len() + escaped.len());
    let mut rest = RUNTIME_TEMPLATE;
    while let Some(position) = rest.find(BYTECODE_PLACEHOLDER) {
        out.push_str(&rest[..position]);
        if replaced {
            // Keep any later literal occurrence intact; the template only has
            // one real placeholder, and comments must not be substituted.
            out.push_str(BYTECODE_PLACEHOLDER);
        } else {
            out.push_str(&escaped);
            replaced = true;
        }
        rest = &rest[position + BYTECODE_PLACEHOLDER.len()..];
    }
    out.push_str(rest);
    assert!(
        replaced,
        "runtime template must contain the bytecode placeholder"
    );
    out
}

/// Compose the runtime prefix followed by a test driver in the same chunk.
pub fn compose_script(blob: &[u8], driver: &str) -> String {
    let mut script = compose_runtime_with_blob(blob);
    script.push('\n');
    script.push_str(driver);
    script.push('\n');
    script
}
