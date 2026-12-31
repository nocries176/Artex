//! Lua 5.1 runtime value model used by the Rust reference interpreter.
//!
//! Values are immutable handles (`Nil`, booleans, `f64`, byte strings) plus
//! reference values for tables and functions. Tables support ordinary host
//! indexing with `__index`/`__newindex`; arithmetic, comparison, concatenation,
//! unary operators and length follow Lua 5.1 semantics, including metamethods.

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::fmt;
use std::rc::Rc;

use crate::error::VmError;

/// Shared mutable table handle.
pub type TableRef = Rc<RefCell<Table>>;

/// Host callback used for native functions and metamethods.
pub type HostCallback = Rc<dyn Fn(&[Value]) -> Result<Vec<Value>, VmError>>;

const MAX_METAMETHOD_DEPTH: usize = 100;

/// A Lua value visible to bytecode.
#[derive(Clone)]
pub enum Value {
    Nil,
    Boolean(bool),
    Number(f64),
    String(Rc<[u8]>),
    Table(TableRef),
    Function(FunctionRef),
}

impl Value {
    pub fn string(bytes: impl Into<Vec<u8>>) -> Self {
        Self::String(Rc::from(bytes.into()))
    }

    pub fn from_text(text: &str) -> Self {
        Self::string(text.as_bytes().to_vec())
    }

    pub fn table(table: TableRef) -> Self {
        Self::Table(table)
    }

    pub fn function(function: FunctionRef) -> Self {
        Self::Function(function)
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Nil => "nil",
            Self::Boolean(_) => "boolean",
            Self::Number(_) => "number",
            Self::String(_) => "string",
            Self::Table(_) => "table",
            Self::Function(_) => "function",
        }
    }

    pub fn is_truthy(&self) -> bool {
        !matches!(self, Self::Nil | Self::Boolean(false))
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::String(bytes) => Some(bytes),
            _ => None,
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nil => write!(f, "Nil"),
            Self::Boolean(value) => write!(f, "Boolean({value})"),
            Self::Number(value) => {
                write!(f, "Number({:?} / bits=0x{:016X})", value, value.to_bits())
            }
            Self::String(bytes) => write!(f, "String({bytes:?})"),
            Self::Table(table) => write!(f, "Table({:p})", Rc::as_ptr(table)),
            Self::Function(function) => write!(f, "Function({:p})", Rc::as_ptr(&function.0)),
        }
    }
}

/// Rust-side exact equality: numbers compare by bit pattern so `-0.0`, `0.0`
/// and distinct NaN payloads stay distinguishable in round-trip assertions.
/// Lua equality is implemented separately by [`lua_equal`].
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Nil, Self::Nil) => true,
            (Self::Boolean(a), Self::Boolean(b)) => a == b,
            (Self::Number(a), Self::Number(b)) => a.to_bits() == b.to_bits(),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Table(a), Self::Table(b)) => Rc::ptr_eq(a, b),
            (Self::Function(a), Self::Function(b)) => a.ptr_eq(b),
            _ => false,
        }
    }
}

/// Identity-bearing function value.
#[derive(Clone)]
pub struct FunctionRef(Rc<Function>);

pub(crate) enum FunctionKind {
    Root { proto_index: usize },
    Host(HostCallback),
}

pub(crate) struct Function {
    pub(crate) kind: FunctionKind,
    environment: RefCell<TableRef>,
}

impl FunctionRef {
    fn new(kind: FunctionKind, environment: TableRef) -> Self {
        Self(Rc::new(Function {
            kind,
            environment: RefCell::new(environment),
        }))
    }

    /// A root VM function whose environment is dynamically readable/mutable.
    pub fn root(proto_index: usize, environment: TableRef) -> Self {
        Self::new(FunctionKind::Root { proto_index }, environment)
    }

    /// A host function usable as a global value or metamethod.
    pub fn host<F>(callback: F) -> Self
    where
        F: Fn(&[Value]) -> Result<Vec<Value>, VmError> + 'static,
    {
        Self::new(FunctionKind::Host(Rc::new(callback)), Table::new())
    }

    /// Host function with an explicit initial environment (useful for
    /// `getfenv`/`setfenv` identity tests).
    pub fn host_with_environment<F>(callback: F, environment: TableRef) -> Self
    where
        F: Fn(&[Value]) -> Result<Vec<Value>, VmError> + 'static,
    {
        Self::new(FunctionKind::Host(Rc::new(callback)), environment)
    }

    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }

    /// Current environment (`getfenv` source of truth). Never cached by the
    /// interpreter across instructions.
    pub fn environment(&self) -> TableRef {
        self.0.environment.borrow().clone()
    }

    /// Replace the function environment (`setfenv` equivalent).
    pub fn set_environment(&self, environment: TableRef) {
        *self.0.environment.borrow_mut() = environment;
    }

    pub(crate) fn root_proto_index(&self) -> Option<usize> {
        match self.0.kind {
            FunctionKind::Root { proto_index } => Some(proto_index),
            FunctionKind::Host(_) => None,
        }
    }
}

impl fmt::Debug for FunctionRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FunctionRef({:p})", Rc::as_ptr(&self.0))
    }
}

/// Canonical table key. Nil and NaN are rejected; numeric keys canonicalize
/// `-0.0` to `0.0`, as Lua requires.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LuaKey {
    Boolean(bool),
    Number(u64),
    String(Rc<[u8]>),
    Table(usize),
    Function(usize),
}

impl LuaKey {
    fn from_value(value: &Value) -> Result<Self, VmError> {
        match value {
            Value::Nil => Err(VmError::InvalidTableKey {
                reason: "table index is nil",
            }),
            Value::Boolean(value) => Ok(Self::Boolean(*value)),
            Value::Number(value) => {
                if value.is_nan() {
                    return Err(VmError::InvalidTableKey {
                        reason: "table index is NaN",
                    });
                }
                let canonical = if *value == 0.0 { 0.0 } else { *value };
                Ok(Self::Number(canonical.to_bits()))
            }
            Value::String(bytes) => Ok(Self::String(bytes.clone())),
            Value::Table(table) => Ok(Self::Table(Rc::as_ptr(table) as usize)),
            Value::Function(function) => Ok(Self::Function(Rc::as_ptr(&function.0) as usize)),
        }
    }
}

/// A Lua table: sparse hash map plus optional metatable.
#[derive(Default)]
pub struct Table {
    entries: BTreeMap<LuaKey, Value>,
    metatable: Option<TableRef>,
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Table")
            .field("entries", &self.entries.len())
            .field("has_metatable", &self.metatable.is_some())
            .finish()
    }
}

impl Table {
    pub fn new() -> TableRef {
        Rc::new(RefCell::new(Self::default()))
    }

    pub fn raw_get(&self, key: &Value) -> Value {
        match LuaKey::from_value(key) {
            Ok(key) => self.entries.get(&key).cloned().unwrap_or(Value::Nil),
            Err(_) => Value::Nil,
        }
    }

    pub fn raw_set(&mut self, key: Value, value: Value) -> Result<(), VmError> {
        let key = LuaKey::from_value(&key)?;
        if value == Value::Nil {
            self.entries.remove(&key);
        } else {
            self.entries.insert(key, value);
        }
        Ok(())
    }

    pub fn metatable(&self) -> Option<TableRef> {
        self.metatable.clone()
    }

    pub fn set_metatable(&mut self, metatable: Option<TableRef>) {
        self.metatable = metatable;
    }

    /// Number of currently stored (non-nil) raw entries.
    pub fn raw_len(&self) -> usize {
        self.entries.len()
    }

    /// Raw array border for `#table`: consecutive integer keys `1..=n`.
    pub fn raw_sequence_len(&self) -> usize {
        let mut n = 0usize;
        loop {
            let key = Value::Number((n + 1) as f64);
            if self.raw_get(&key) == Value::Nil {
                return n;
            }
            n += 1;
        }
    }
}

fn metatable_of(value: &Value) -> Option<TableRef> {
    match value {
        Value::Table(table) => table.borrow().metatable(),
        _ => None,
    }
}

pub fn get_metamethod(value: &Value, event: &str) -> Option<Value> {
    let metatable = metatable_of(value)?;
    let key = Value::from_text(event);
    let result = metatable.borrow().raw_get(&key);
    if result == Value::Nil {
        None
    } else {
        Some(result)
    }
}

fn call_function(function: &FunctionRef, args: &[Value]) -> Result<Vec<Value>, VmError> {
    match &function.0.kind {
        FunctionKind::Host(callback) => callback(args),
        FunctionKind::Root { proto_index } => Err(VmError::UnsupportedRootCall {
            proto_index: *proto_index,
        }),
    }
}

fn call_value(value: &Value, args: &[Value]) -> Result<Vec<Value>, VmError> {
    match value {
        Value::Function(function) => call_function(function, args),
        other => Err(VmError::call(other.type_name())),
    }
}

fn call_metamethod(value: &Value, args: &[Value]) -> Result<Vec<Value>, VmError> {
    call_value(value, args)
}

/// Ordinary table read (`table[key]`), honoring `__index` tables/functions.
pub fn table_get(table: &TableRef, key: &Value) -> Result<Value, VmError> {
    let mut current = table.clone();
    for _ in 0..=MAX_METAMETHOD_DEPTH {
        let raw = current.borrow().raw_get(key);
        if raw != Value::Nil {
            return Ok(raw);
        }
        let Some(index) = get_metamethod(&Value::Table(current.clone()), "__index") else {
            return Ok(Value::Nil);
        };
        match index {
            Value::Table(next) => {
                current = next;
            }
            Value::Function(_) => {
                let mut results =
                    call_metamethod(&index, &[Value::Table(current.clone()), key.clone()])?;
                return Ok(if results.is_empty() {
                    Value::Nil
                } else {
                    results.remove(0)
                });
            }
            other => return Err(VmError::call(other.type_name())),
        }
    }
    Err(VmError::MetamethodDepth)
}

/// Ordinary table write (`table[key] = value`), honoring `__newindex`.
pub fn table_set(table: &TableRef, key: Value, value: Value) -> Result<(), VmError> {
    // Validate the key even if a metamethod is present: Lua rejects nil/NaN
    // keys at the indexing operation before invoking __newindex.
    LuaKey::from_value(&key)?;
    let mut current = table.clone();
    for _ in 0..=MAX_METAMETHOD_DEPTH {
        let present = current.borrow().raw_get(&key) != Value::Nil;
        if present {
            return current.borrow_mut().raw_set(key, value);
        }
        let Some(newindex) = get_metamethod(&Value::Table(current.clone()), "__newindex") else {
            return current.borrow_mut().raw_set(key, value);
        };
        match newindex {
            Value::Table(next) => {
                current = next;
            }
            Value::Function(_) => {
                call_metamethod(&newindex, &[Value::Table(current.clone()), key, value])?;
                return Ok(());
            }
            other => return Err(VmError::call(other.type_name())),
        }
    }
    Err(VmError::MetamethodDepth)
}

/// Host indexing (`value[key]`) used by `GETTABLE`. Tables honor
/// `__index`; other value kinds have no metatable in the reference model.
pub fn index_get(value: &Value, key: &Value) -> Result<Value, VmError> {
    match value {
        Value::Table(table) => table_get(table, key),
        other => Err(VmError::index(other.type_name())),
    }
}

/// Host indexed assignment (`value[key] = new_value`) used by `SETTABLE`.
/// Tables honor `__newindex`; other value kinds cannot be indexed.
pub fn index_set(value: &Value, key: Value, new_value: Value) -> Result<(), VmError> {
    match value {
        Value::Table(table) => table_set(table, key, new_value),
        other => Err(VmError::index(other.type_name())),
    }
}

/// Whether a string/number can be converted to a Lua number.
pub fn parse_lua_number(bytes: &[u8]) -> Option<f64> {
    fn is_space(byte: u8) -> bool {
        matches!(byte, b' ' | b'\t' | b'\n' | b'\x0B' | b'\x0C' | b'\r')
    }

    // luaO_str2d rejects any 'n'/'N' first so "inf"/"nan" are not numbers.
    if bytes.iter().any(|byte| matches!(byte, b'n' | b'N')) {
        return None;
    }
    let mut start = 0usize;
    let mut end = bytes.len();
    while start < end && is_space(bytes[start]) {
        start += 1;
    }
    while end > start && is_space(bytes[end - 1]) {
        end -= 1;
    }
    if start == end {
        return None;
    }
    let trimmed = &bytes[start..end];
    // Only ASCII is accepted by strtod/strtoul for the numeric grammar.
    let text = std::str::from_utf8(trimmed).ok()?;

    if text.contains('x') || text.contains('X') {
        let (negative, body) = if let Some(rest) = text.strip_prefix('-') {
            (true, rest)
        } else if let Some(rest) = text.strip_prefix('+') {
            (false, rest)
        } else {
            (false, text)
        };
        let digits = body
            .strip_prefix("0x")
            .or_else(|| body.strip_prefix("0X"))?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let unsigned = u64::from_str_radix(digits, 16).ok()? as f64;
        return Some(if negative { -unsigned } else { unsigned });
    }

    // Rust's parser accepts the same finite decimal grammar used by strtod
    // here (`+3`, `.5`, `5.`, exponent forms) after whitespace trimming.
    text.parse::<f64>().ok()
}

pub fn to_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => Some(*number),
        Value::String(bytes) => parse_lua_number(bytes),
        _ => None,
    }
}

/// Lua 5.1's default number-to-string (`%.14g` on the host C runtime, using
/// the MSVC exponent and infinity/NaN spelling observed on Lua 5.1.5 Windows).
///
/// Rounding is half-away-from-zero on the exact decimal expansion of the
/// binary64 value, matching the MSVC CRT observed through Lua 5.1.5 (Rust's
/// own `{:.13e}` uses ties-to-even and differs on exact midpoint values such
/// as `123456789012345.0`). Exact decimal digits are obtained from a fixed
/// 1074-place expansion; every finite binary64 value fits because the
/// smallest subnormal is `2^-1074`.
pub fn format_lua_number(number: f64) -> String {
    if number.is_nan() {
        return if number.is_sign_negative() {
            "-1.#IND".to_string()
        } else {
            "1.#QNAN".to_string()
        };
    }
    if number.is_infinite() {
        return if number.is_sign_negative() {
            "-1.#INF".to_string()
        } else {
            "1.#INF".to_string()
        };
    }

    let negative = number.is_sign_negative();
    let abs = number.abs();
    if abs == 0.0 {
        // MSVC %g prints a sign for negative zero.
        return if negative {
            "-0".to_string()
        } else {
            "0".to_string()
        };
    }

    // Exact fixed-point expansion with 1074 fractional places. Concatenating
    // integer and fractional digits gives the full exact digit sequence.
    let fixed = format!("{abs:.1074}");
    let (int_part, frac_part) = fixed
        .split_once('.')
        .expect("fixed formatting always contains a decimal point");
    let int_len = int_part.len() as i32;
    let mut exact_digits = String::with_capacity(int_part.len() + frac_part.len());
    exact_digits.push_str(int_part);
    exact_digits.push_str(frac_part);

    let first_nonzero = exact_digits
        .bytes()
        .position(|byte| byte != b'0')
        .expect("non-zero value has a non-zero digit");
    let mut exponent = int_len - 1 - first_nonzero as i32;
    let significant = &exact_digits[first_nonzero..];
    let mut kept: Vec<u8> = significant.bytes().take(14).collect();
    // Round to 14 significant digits, half away from zero: the first dropped
    // digit being >= 5 always rounds up, including exact midpoints.
    if significant.len() > 14 && significant.as_bytes()[14] >= b'5' {
        let mut carry = true;
        for digit in kept.iter_mut().rev() {
            if !carry {
                break;
            }
            if *digit == b'9' {
                *digit = b'0';
            } else {
                *digit += 1;
                carry = false;
            }
        }
        if carry {
            kept.insert(0, b'1');
            kept.pop();
            exponent += 1;
        }
    }
    while kept.len() > 1 && kept.last() == Some(&b'0') {
        kept.pop();
    }
    let digits = String::from_utf8(kept).expect("decimal digits are ASCII");

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if !(-4..14).contains(&exponent) {
        let mut chars = digits.chars();
        out.push(chars.next().expect("nonzero digits"));
        let rest: String = chars.collect();
        if !rest.is_empty() {
            out.push('.');
            out.push_str(&rest);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        out.push_str(&format!("{:03}", exponent.abs()));
    } else if exponent >= 0 {
        let split = exponent as usize + 1;
        if digits.len() <= split {
            out.push_str(&digits);
            for _ in digits.len()..split {
                out.push('0');
            }
        } else {
            out.push_str(&digits[..split]);
            out.push('.');
            out.push_str(&digits[split..]);
        }
    } else {
        out.push_str("0.");
        for _ in 0..(-exponent - 1) {
            out.push('0');
        }
        out.push_str(&digits);
    }
    out
}

fn number_string_bytes(number: f64) -> Vec<u8> {
    format_lua_number(number).into_bytes()
}

fn find_binary_metamethod(
    left: &Value,
    right: &Value,
    event: &str,
) -> Result<Option<Value>, VmError> {
    if let Some(value) = get_metamethod(left, event) {
        if !matches!(value, Value::Function(_)) {
            return Err(VmError::call(value.type_name()));
        }
        return Ok(Some(value));
    }
    if let Some(value) = get_metamethod(right, event) {
        if !matches!(value, Value::Function(_)) {
            return Err(VmError::call(value.type_name()));
        }
        return Ok(Some(value));
    }
    Ok(None)
}

fn first_metamethod_result(metamethod: &Value, args: &[Value]) -> Result<Value, VmError> {
    let mut results = call_metamethod(metamethod, args)?;
    Ok(if results.is_empty() {
        Value::Nil
    } else {
        results.remove(0)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArithmeticOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
}

impl ArithmeticOp {
    fn metamethod(self) -> &'static str {
        match self {
            Self::Add => "__add",
            Self::Sub => "__sub",
            Self::Mul => "__mul",
            Self::Div => "__div",
            Self::Mod => "__mod",
            Self::Pow => "__pow",
        }
    }

    fn apply(self, left: f64, right: f64) -> f64 {
        match self {
            Self::Add => left + right,
            Self::Sub => left - right,
            Self::Mul => left * right,
            Self::Div => left / right,
            Self::Mod => left - (left / right).floor() * right,
            Self::Pow => left.powf(right),
        }
    }
}

fn arithmetic_error_operand(left: &Value, right: &Value) -> &'static str {
    if to_number(left).is_none() {
        left.type_name()
    } else {
        right.type_name()
    }
}

pub fn arithmetic(op: ArithmeticOp, left: &Value, right: &Value) -> Result<Value, VmError> {
    if let (Some(lhs), Some(rhs)) = (to_number(left), to_number(right)) {
        return Ok(Value::Number(op.apply(lhs, rhs)));
    }
    if let Some(metamethod) = find_binary_metamethod(left, right, op.metamethod())? {
        return first_metamethod_result(&metamethod, &[left.clone(), right.clone()]);
    }
    Err(VmError::arithmetic(arithmetic_error_operand(left, right)))
}

pub fn unary_minus(value: &Value) -> Result<Value, VmError> {
    if let Some(number) = to_number(value) {
        return Ok(Value::Number(-number));
    }
    if let Some(metamethod) = get_metamethod(value, "__unm") {
        return first_metamethod_result(&metamethod, &[value.clone(), value.clone()]);
    }
    Err(VmError::arithmetic(value.type_name()))
}

pub fn logical_not(value: &Value) -> Value {
    Value::Boolean(!value.is_truthy())
}

fn concat_part(value: &Value) -> Option<Vec<u8>> {
    match value {
        Value::String(bytes) => Some(bytes.to_vec()),
        Value::Number(number) => Some(number_string_bytes(*number)),
        _ => None,
    }
}

pub fn concat(left: &Value, right: &Value) -> Result<Value, VmError> {
    if let (Some(mut lhs), Some(rhs)) = (concat_part(left), concat_part(right)) {
        lhs.extend_from_slice(&rhs);
        return Ok(Value::string(lhs));
    }
    if let Some(metamethod) = find_binary_metamethod(left, right, "__concat")? {
        return first_metamethod_result(&metamethod, &[left.clone(), right.clone()]);
    }
    let operand = if concat_part(left).is_none() {
        left.type_name()
    } else {
        right.type_name()
    };
    Err(VmError::concat(operand))
}

pub fn length(value: &Value) -> Result<Value, VmError> {
    match value {
        Value::String(bytes) => Ok(Value::Number(bytes.len() as f64)),
        Value::Table(table) => Ok(Value::Number(table.borrow().raw_sequence_len() as f64)),
        other => Err(VmError::length(other.type_name())),
    }
}

fn get_comparison_metamethod(left: &Value, right: &Value, event: &str) -> Option<Value> {
    let left_method = get_metamethod(left, event)?;
    let right_method = get_metamethod(right, event)?;
    match (&left_method, &right_method) {
        (Value::Function(a), Value::Function(b)) if a.ptr_eq(b) => Some(left_method),
        _ => None,
    }
}

fn compare_metamethod(left: &Value, right: &Value, event: &str) -> Result<Option<bool>, VmError> {
    let Some(metamethod) = get_comparison_metamethod(left, right, event) else {
        return Ok(None);
    };
    match metamethod {
        Value::Function(_) => {}
        other => return Err(VmError::call(other.type_name())),
    }
    let result = first_metamethod_result(&metamethod, &[left.clone(), right.clone()])?;
    Ok(Some(result.is_truthy()))
}

/// Lua `==` (and `~=` when negated).
pub fn lua_equal(left: &Value, right: &Value) -> Result<bool, VmError> {
    match (left, right) {
        (Value::Nil, Value::Nil) => Ok(true),
        (Value::Boolean(a), Value::Boolean(b)) => Ok(a == b),
        (Value::Number(a), Value::Number(b)) => Ok(a == b),
        (Value::String(a), Value::String(b)) => Ok(a == b),
        (Value::Function(a), Value::Function(b)) => Ok(a.ptr_eq(b)),
        (Value::Table(a), Value::Table(b)) => {
            if Rc::ptr_eq(a, b) {
                return Ok(true);
            }
            match compare_metamethod(left, right, "__eq")? {
                Some(result) => Ok(result),
                None => Ok(false),
            }
        }
        _ => Ok(false),
    }
}

fn primitive_order(left: &Value, right: &Value) -> Option<Ordering> {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.partial_cmp(b),
        // Lua 5.1 compares strings bytewise via strcoll; the default C locale
        // used by the VM runtime gives unsigned byte lexicographic order.
        (Value::String(a), Value::String(b)) => Some(a.as_ref().cmp(b.as_ref())),
        _ => None,
    }
}

fn compare_order(left: &Value, right: &Value, or_equal: bool) -> Result<bool, VmError> {
    if let (Value::Number(a), Value::Number(b)) = (left, right) {
        // Any comparison involving NaN is false.
        return Ok(if or_equal { a <= b } else { a < b });
    }
    if let (Value::String(a), Value::String(b)) = (left, right) {
        return Ok(if or_equal { a <= b } else { a < b });
    }
    let event = if or_equal { "__le" } else { "__lt" };
    if let Some(result) = compare_metamethod(left, right, event)? {
        return Ok(result);
    }
    if or_equal {
        // Lua 5.1 fallback: a <= b is not (b < a).
        if let Some(result) = compare_metamethod(right, left, "__lt")? {
            return Ok(!result);
        }
    }
    Err(VmError::Compare {
        left: left.type_name(),
        right: right.type_name(),
    })
}

pub fn less_than(left: &Value, right: &Value) -> Result<bool, VmError> {
    compare_order(left, right, false)
}

pub fn less_equal(left: &Value, right: &Value) -> Result<bool, VmError> {
    compare_order(left, right, true)
}

/// Raw option ordering helper exposed for tests/diagnostics.
pub fn raw_order(left: &Value, right: &Value) -> Option<Ordering> {
    primitive_order(left, right)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn table_with_metatable(metatable: &TableRef) -> Value {
        let table = Table::new();
        table.borrow_mut().set_metatable(Some(metatable.clone()));
        Value::Table(table)
    }

    fn host(value: impl Fn(&[Value]) -> Result<Vec<Value>, VmError> + 'static) -> Value {
        Value::Function(FunctionRef::host(value))
    }

    #[test]
    fn lua_equality_handles_nan_negative_zero_and_metamethods() {
        assert!(lua_equal(&Value::Number(-0.0), &Value::Number(0.0)).unwrap());
        assert!(!lua_equal(&Value::Number(f64::NAN), &Value::Number(f64::NAN)).unwrap());
        assert!(lua_equal(&Value::Nil, &Value::Nil).unwrap());
        assert!(lua_equal(&Value::Boolean(true), &Value::Boolean(true)).unwrap());
        assert!(!lua_equal(&Value::Boolean(true), &Value::Boolean(false)).unwrap());
        assert!(lua_equal(&Value::from_text("ab"), &Value::string(b"ab".to_vec())).unwrap());
        assert!(!lua_equal(&Value::from_text("ab"), &Value::from_text("ac")).unwrap());
        assert!(!lua_equal(&Value::Number(1.0), &Value::from_text("1")).unwrap());

        let table_a = Table::new();
        let table_b = Table::new();
        let a = Value::Table(table_a.clone());
        let b = Value::Table(table_b.clone());
        assert!(lua_equal(&a, &a).unwrap());
        assert!(!lua_equal(&a, &b).unwrap());

        let eq_function = host(|args| {
            assert_eq!(args.len(), 2);
            Ok(vec![Value::Boolean(true)])
        });
        let mt = Table::new();
        mt.borrow_mut()
            .raw_set(Value::from_text("__eq"), eq_function)
            .unwrap();
        let c = table_with_metatable(&mt);
        let d = table_with_metatable(&mt);
        assert!(lua_equal(&c, &d).unwrap());
        // `__eq` is only used when both tables share the same metamethod.
        assert!(!lua_equal(&c, &b).unwrap());
        // Table versus non-table never consults `__eq`.
        assert!(!lua_equal(&c, &Value::Number(1.0)).unwrap());
    }

    #[test]
    fn arithmetic_supports_string_coercion_floor_modulo_pow_and_signed_zero() {
        let add = |left: Value, right: Value| arithmetic(ArithmeticOp::Add, &left, &right).unwrap();
        assert_eq!(
            add(Value::Number(2.5), Value::Number(4.0)),
            Value::Number(6.5)
        );
        assert_eq!(
            add(Value::from_text(" 12 "), Value::from_text("0x10")),
            Value::Number(28.0)
        );

        assert_eq!(
            arithmetic(ArithmeticOp::Sub, &Value::Number(5.0), &Value::Number(7.0)).unwrap(),
            Value::Number(-2.0)
        );
        assert_eq!(
            arithmetic(ArithmeticOp::Mul, &Value::Number(-3.0), &Value::Number(4.0)).unwrap(),
            Value::Number(-12.0)
        );
        assert_eq!(
            arithmetic(ArithmeticOp::Div, &Value::Number(1.0), &Value::Number(0.0)).unwrap(),
            Value::Number(f64::INFINITY)
        );
        match arithmetic(ArithmeticOp::Div, &Value::Number(0.0), &Value::Number(0.0)).unwrap() {
            Value::Number(value) => assert!(value.is_nan()),
            other => panic!("expected NaN, got {other:?}"),
        }
        let negative_zero =
            arithmetic(ArithmeticOp::Mul, &Value::Number(0.0), &Value::Number(-1.0)).unwrap();
        assert_eq!(negative_zero, Value::Number(-0.0));
        assert!(negative_zero == Value::Number(-0.0));
        assert!(!(negative_zero == Value::Number(0.0)));

        assert_eq!(
            arithmetic(ArithmeticOp::Mod, &Value::Number(-7.0), &Value::Number(3.0)).unwrap(),
            Value::Number(2.0)
        );
        assert_eq!(
            arithmetic(ArithmeticOp::Mod, &Value::Number(5.5), &Value::Number(2.0)).unwrap(),
            Value::Number(1.5)
        );
        assert_eq!(
            arithmetic(ArithmeticOp::Mod, &Value::Number(-5.5), &Value::Number(2.0)).unwrap(),
            Value::Number(0.5)
        );
        assert_eq!(
            arithmetic(ArithmeticOp::Pow, &Value::Number(2.0), &Value::Number(10.0)).unwrap(),
            Value::Number(1024.0)
        );
    }

    #[test]
    fn arithmetic_errors_report_the_offending_operand() {
        let error = arithmetic(ArithmeticOp::Add, &Value::Nil, &Value::Number(1.0)).unwrap_err();
        assert_eq!(
            error,
            VmError::Arithmetic {
                operand_type: "nil"
            }
        );
        assert_eq!(
            error.to_string(),
            "attempt to perform arithmetic on a nil value"
        );

        let error = arithmetic(
            ArithmeticOp::Mul,
            &Value::Number(1.0),
            &Value::Boolean(true),
        )
        .unwrap_err();
        assert_eq!(
            error,
            VmError::Arithmetic {
                operand_type: "boolean"
            }
        );

        let error = arithmetic(
            ArithmeticOp::Pow,
            &Value::from_text("not-a-number"),
            &Value::Number(2.0),
        )
        .unwrap_err();
        assert_eq!(
            error,
            VmError::Arithmetic {
                operand_type: "string"
            }
        );
        assert_eq!(
            error.to_string(),
            "attempt to perform arithmetic on a string value"
        );
    }

    #[test]
    fn arithmetic_unary_concat_and_index_metamethods_dispatch_like_lua51() {
        let seen = Rc::new(RefCell::new(Vec::<Vec<Value>>::new()));
        let seen_add = seen.clone();
        let mt = Table::new();
        mt.borrow_mut()
            .raw_set(
                Value::from_text("__add"),
                host(move |args| {
                    seen_add.borrow_mut().push(args.to_vec());
                    Ok(vec![Value::Number(42.0)])
                }),
            )
            .unwrap();
        mt.borrow_mut()
            .raw_set(
                Value::from_text("__unm"),
                host(|args| {
                    assert_eq!(args.len(), 2);
                    assert!(matches!(&args[0], Value::Table(left) if matches!(&args[1], Value::Table(right) if Rc::ptr_eq(left, right))));
                    Ok(vec![Value::Number(-9.0)])
                }),
            )
            .unwrap();
        mt.borrow_mut()
            .raw_set(
                Value::from_text("__concat"),
                host(|_args| Ok(vec![Value::from_text("joined")])),
            )
            .unwrap();

        let object = table_with_metatable(&mt);
        assert_eq!(
            arithmetic(ArithmeticOp::Add, &object, &Value::Number(1.0)).unwrap(),
            Value::Number(42.0)
        );
        let calls = seen.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0][0], object);
        assert_eq!(calls[0][1], Value::Number(1.0));
        drop(calls);

        assert_eq!(unary_minus(&object).unwrap(), Value::Number(-9.0));
        assert_eq!(
            concat(&Value::from_text("x"), &object).unwrap(),
            Value::from_text("joined")
        );
        // Concatenation of primitives uses number-to-string conversion.
        assert_eq!(
            concat(&Value::from_text("n="), &Value::Number(1.5)).unwrap(),
            Value::from_text("n=1.5")
        );
        let error = concat(&Value::from_text("x"), &Value::Boolean(true)).unwrap_err();
        assert_eq!(
            error,
            VmError::Concat {
                operand_type: "boolean"
            }
        );
        assert_eq!(error.to_string(), "attempt to concatenate a boolean value");
        let error = concat(&Value::Nil, &Value::from_text("x")).unwrap_err();
        assert_eq!(
            error,
            VmError::Concat {
                operand_type: "nil"
            }
        );
        assert_eq!(
            unary_minus(&Value::from_text("bad")).unwrap_err(),
            VmError::Arithmetic {
                operand_type: "string"
            }
        );

        // __index table chain.
        let fallback = Table::new();
        fallback
            .borrow_mut()
            .raw_set(Value::Number(7.0), Value::from_text("seven"))
            .unwrap();
        let index_mt = Table::new();
        index_mt
            .borrow_mut()
            .raw_set(Value::from_text("__index"), Value::Table(fallback.clone()))
            .unwrap();
        let proxy = table_with_metatable(&index_mt);
        let Value::Table(proxy_ref) = &proxy else {
            panic!("proxy is a table");
        };
        assert_eq!(
            table_get(proxy_ref, &Value::Number(7.0)).unwrap(),
            Value::from_text("seven")
        );
        // A nil or NaN read returns nil without raising.
        assert_eq!(table_get(proxy_ref, &Value::Nil).unwrap(), Value::Nil);
        assert_eq!(
            table_get(proxy_ref, &Value::Number(f64::NAN)).unwrap(),
            Value::Nil
        );

        // __index function.
        let function_index_mt = Table::new();
        function_index_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__index"),
                host(|args| {
                    let key = to_number(&args[1]).expect("numeric key");
                    Ok(vec![Value::Number(key * 2.0)])
                }),
            )
            .unwrap();
        let function_proxy = table_with_metatable(&function_index_mt);
        let Value::Table(function_proxy_ref) = &function_proxy else {
            panic!("proxy is a table");
        };
        assert_eq!(
            table_get(function_proxy_ref, &Value::Number(21.0)).unwrap(),
            Value::Number(42.0)
        );

        // __newindex table and function forms.
        let target = Table::new();
        let newindex_mt = Table::new();
        newindex_mt
            .borrow_mut()
            .raw_set(Value::from_text("__newindex"), Value::Table(target.clone()))
            .unwrap();
        let newindex_proxy = table_with_metatable(&newindex_mt);
        let Value::Table(newindex_proxy_ref) = &newindex_proxy else {
            panic!("proxy is a table");
        };
        table_set(
            newindex_proxy_ref,
            Value::from_text("k"),
            Value::Number(3.0),
        )
        .unwrap();
        assert_eq!(
            newindex_proxy_ref.borrow().raw_get(&Value::from_text("k")),
            Value::Nil
        );
        assert_eq!(
            target.borrow().raw_get(&Value::from_text("k")),
            Value::Number(3.0)
        );

        let log = Rc::new(RefCell::new(Vec::<Vec<Value>>::new()));
        let log_writer = log.clone();
        let function_newindex_mt = Table::new();
        function_newindex_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__newindex"),
                host(move |args| {
                    log_writer.borrow_mut().push(args.to_vec());
                    Ok(Vec::new())
                }),
            )
            .unwrap();
        let function_newindex_proxy = table_with_metatable(&function_newindex_mt);
        let Value::Table(function_newindex_proxy_ref) = &function_newindex_proxy else {
            panic!("proxy is a table");
        };
        table_set(
            function_newindex_proxy_ref,
            Value::from_text("k2"),
            Value::Number(4.0),
        )
        .unwrap();
        assert_eq!(log.borrow().len(), 1);
        assert_eq!(log.borrow()[0][1], Value::from_text("k2"));
        assert_eq!(log.borrow()[0][2], Value::Number(4.0));

        // nil/NaN keys are rejected on write even when __newindex exists.
        assert_eq!(
            table_set(function_newindex_proxy_ref, Value::Nil, Value::Number(1.0)).unwrap_err(),
            VmError::InvalidTableKey {
                reason: "table index is nil"
            }
        );
        assert_eq!(
            table_set(
                function_newindex_proxy_ref,
                Value::Number(f64::NAN),
                Value::Number(1.0)
            )
            .unwrap_err(),
            VmError::InvalidTableKey {
                reason: "table index is NaN"
            }
        );
    }

    #[test]
    fn comparison_and_length_follow_lua51_rules() {
        assert!(less_than(&Value::Number(1.0), &Value::Number(2.0)).unwrap());
        assert!(less_equal(&Value::Number(2.0), &Value::Number(2.0)).unwrap());
        assert!(!less_than(&Value::Number(f64::NAN), &Value::Number(2.0)).unwrap());
        assert!(!less_equal(&Value::Number(2.0), &Value::Number(f64::NAN)).unwrap());
        assert!(less_than(&Value::from_text("abc"), &Value::from_text("abd")).unwrap());
        assert_eq!(
            less_than(&Value::Boolean(true), &Value::Number(1.0)).unwrap_err(),
            VmError::Compare {
                left: "boolean",
                right: "number"
            }
        );

        let lt_mt = Table::new();
        lt_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__lt"),
                host(|_| Ok(vec![Value::Boolean(false)])),
            )
            .unwrap();
        let left = table_with_metatable(&lt_mt);
        let right = table_with_metatable(&lt_mt);
        assert!(!less_than(&left, &right).unwrap());
        // `a <= b` without `__le` falls back to `not (b < a)`.
        assert!(less_equal(&left, &right).unwrap());

        let le_mt = Table::new();
        let le_calls = Rc::new(RefCell::new(0usize));
        let le_calls_writer = le_calls.clone();
        le_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__le"),
                host(move |_| {
                    *le_calls_writer.borrow_mut() += 1;
                    Ok(vec![Value::Boolean(true)])
                }),
            )
            .unwrap();
        let left_le = table_with_metatable(&le_mt);
        let right_le = table_with_metatable(&le_mt);
        assert!(less_equal(&left_le, &right_le).unwrap());
        assert_eq!(*le_calls.borrow(), 1);

        // Distinct __lt metamethods do not compare (Lua 5.1 requires equality).
        let other_lt_mt = Table::new();
        other_lt_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__lt"),
                host(|_| Ok(vec![Value::Boolean(true)])),
            )
            .unwrap();
        let other = table_with_metatable(&other_lt_mt);
        assert_eq!(
            less_than(&left, &other).unwrap_err(),
            VmError::Compare {
                left: "table",
                right: "table"
            }
        );

        assert_eq!(
            length(&Value::string(b"\0ab\xff".to_vec())).unwrap(),
            Value::Number(4.0)
        );
        let table = Table::new();
        table
            .borrow_mut()
            .raw_set(Value::Number(1.0), Value::Boolean(true))
            .unwrap();
        table
            .borrow_mut()
            .raw_set(Value::Number(2.0), Value::Nil)
            .unwrap();
        // __len is not a Lua 5.1 table metamethod.
        let len_mt = Table::new();
        len_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__len"),
                host(|_| Ok(vec![Value::Number(99.0)])),
            )
            .unwrap();
        table.borrow_mut().set_metatable(Some(len_mt));
        assert_eq!(length(&Value::Table(table)).unwrap(), Value::Number(1.0));
        assert_eq!(
            length(&Value::Number(1.0)).unwrap_err(),
            VmError::Length {
                operand_type: "number"
            }
        );
    }

    #[test]
    fn lua_number_parsing_accepts_decimal_and_hex_forms_only() {
        for (text, expected) in [
            (" 12 ", 12.0),
            ("\t-3\n", -3.0),
            ("0x10", 16.0),
            ("0X1f", 31.0),
            ("1e2", 100.0),
            ("+3", 3.0),
            (".5", 0.5),
            ("5.", 5.0),
            ("1e999", f64::INFINITY),
            ("-1e999", f64::NEG_INFINITY),
        ] {
            assert_eq!(
                parse_lua_number(text.as_bytes()),
                Some(expected),
                "parsing {text:?}"
            );
        }
        for text in [
            "", "   ", "inf", "nan", "NaN", "1e", "0x", "0x1.8p1", "12x", "1 2",
        ] {
            assert_eq!(parse_lua_number(text.as_bytes()), None, "parsing {text:?}");
        }
    }

    #[test]
    fn lua_number_formatting_matches_msvc_14g_behavior() {
        let cases: &[(f64, &str)] = &[
            (0.0, "0"),
            (-0.0, "-0"),
            (1.5, "1.5"),
            (-1.5, "-1.5"),
            (100.0, "100"),
            (1e13, "10000000000000"),
            (1e14, "1e+014"),
            (1e15, "1e+015"),
            (1e-4, "0.0001"),
            (1e-5, "1e-005"),
            (123456789012345.0, "1.2345678901235e+014"),
            (-123456789012345.0, "-1.2345678901235e+014"),
            (9007199254740992.0, "9.007199254741e+015"),
            (0.1, "0.1"),
            (1.0 / 3.0, "0.33333333333333"),
            (1.234567890123456, "1.2345678901235"),
            (f64::MAX, "1.7976931348623e+308"),
            (f64::from_bits(1), "4.9406564584125e-324"),
            (2.2250738585072014e-308, "2.2250738585072e-308"),
            (1e100, "1e+100"),
            (1e-100, "1e-100"),
            (100000000000005.0, "1.0000000000001e+014"),
            (123456789012325.0, "1.2345678901233e+014"),
            (123456789012335.0, "1.2345678901234e+014"),
            (f64::INFINITY, "1.#INF"),
            (f64::NEG_INFINITY, "-1.#INF"),
            (f64::NAN, "1.#QNAN"),
            (-f64::NAN, "-1.#IND"),
        ];
        for (value, expected) in cases {
            assert_eq!(
                format_lua_number(*value),
                *expected,
                "formatting {value:?} (bits 0x{:016X})",
                value.to_bits()
            );
        }
    }

    #[test]
    fn logical_not_and_truthiness_follow_lua51() {
        assert!(!Value::Nil.is_truthy());
        assert!(!Value::Boolean(false).is_truthy());
        assert!(Value::Boolean(true).is_truthy());
        assert!(Value::Number(0.0).is_truthy());
        assert!(Value::from_text("").is_truthy());
        assert_eq!(logical_not(&Value::Nil), Value::Boolean(true));
        assert_eq!(logical_not(&Value::Boolean(false)), Value::Boolean(true));
        assert_eq!(logical_not(&Value::Number(0.0)), Value::Boolean(false));
    }
}
