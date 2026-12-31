//! Artex VM runtime value model and execution engine for milestone 4.3.
//!
//! The crate keeps responsibilities separated:
//! - [`value`]: Lua 5.1 values, tables/metatables, number formatting and
//!   arithmetic/comparison/concat semantics for the Rust reference engine.
//! - [`frame`]: frame record, static registers, dynamic spill, exclusive
//!   `top`, `open_base`/`open_valid` and open-range guard helpers.
//! - [`loader`]: strict v1 container loading and one-time instruction decode.
//! - [`interp`]: Rust reference interpreter for the milestone 4.3 opcode
//!   subset (constants/moves, arithmetic, comparisons/logic, concat/unary,
//!   `GETGLOBAL`/`SETGLOBAL`).
//! - [`runtime`]: the standalone Lua 5.1 runtime template and blob embedding.
//!
//! Lowering, CLI integration, closures/upvalues, tables/control-flow/calls and
//! full `RETURN` semantics are intentionally outside this milestone.

pub mod error;
pub mod frame;
pub mod interp;
pub mod loader;
pub mod runtime;
pub mod value;

pub use error::VmError;
pub use frame::{Frame, FrameSnapshot};
pub use interp::{is_supported_opcode, Interpreter, RunOutcome};
pub use loader::{DecodedInstruction, LoadedModule, LoadedPrototype};
pub use runtime::{
    compose_runtime_with_blob, compose_script, escape_lua_string, BYTECODE_PLACEHOLDER,
    RUNTIME_TEMPLATE,
};
pub use value::{
    arithmetic, concat, format_lua_number, get_metamethod, length, less_equal, less_than,
    logical_not, lua_equal, parse_lua_number, table_get, table_set, unary_minus, ArithmeticOp,
    FunctionRef, HostCallback, Table, TableRef, Value,
};
