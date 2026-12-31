//! Execution frame: static registers, dynamic spill storage, exclusive `top`,
//! `open_base`/`open_valid`, explicit vararg count and one-instruction
//! open-range guard helpers.
//!
//! The frame deliberately stores counts explicitly (`nvarargs`, `open_base`,
//! `top`); it never derives a value count from a sparse Lua table length.

use crate::error::VmError;
use crate::value::{FunctionRef, TableRef, Value};

/// Immutable copy of a frame's observable state at a dispatch boundary.
#[derive(Clone, Debug)]
pub struct FrameSnapshot {
    pub prototype_index: usize,
    pub pc: usize,
    pub regs: Vec<Value>,
    pub spill: Vec<Value>,
    pub open_base: usize,
    pub top: usize,
    pub open_valid: bool,
    pub nvarargs: usize,
    pub varargs: Option<Vec<Value>>,
    pub environment: TableRef,
}

/// A VM frame for one executing prototype.
pub struct Frame {
    pub prototype_index: usize,
    pub max_registers: usize,
    pub function: FunctionRef,
    /// Static window `R[0..max_registers-1]`.
    pub regs: Vec<Value>,
    /// Logical addresses `max_registers..`; `spill[0]` is address max.
    pub spill: Vec<Value>,
    /// Captured cell handles (closures are implemented in milestone 4.6).
    pub cells: Vec<TableRef>,
    /// Zero-based next instruction index.
    pub pc: usize,
    /// First conceptual register address written by the active producer.
    pub open_base: usize,
    /// Exclusive end of the active open range.
    pub top: usize,
    /// True only immediately after a producer and before its next dispatch.
    pub open_valid: bool,
    /// Incoming varargs for a vararg prototype (`None` for non-vararg).
    pub varargs: Option<Vec<Value>>,
    /// Explicit incoming vararg count (zero for non-vararg prototypes).
    pub nvarargs: usize,
}

impl Frame {
    /// Create a fresh root frame. Parameters occupy `R[0..param_count-1]`;
    /// extra arguments are copied into `varargs` with an explicit count.
    pub fn new(
        prototype_index: usize,
        max_registers: usize,
        param_count: usize,
        is_vararg: bool,
        function: FunctionRef,
        args: &[Value],
    ) -> Self {
        let mut regs = vec![Value::Nil; max_registers];
        for (index, slot) in regs.iter_mut().enumerate().take(param_count) {
            *slot = args.get(index).cloned().unwrap_or(Value::Nil);
        }

        let (varargs, nvarargs) = if is_vararg {
            let extra = if args.len() > param_count {
                args[param_count..].to_vec()
            } else {
                Vec::new()
            };
            let count = extra.len();
            (Some(extra), count)
        } else {
            (None, 0)
        };

        Self {
            prototype_index,
            max_registers,
            function,
            regs,
            spill: Vec::new(),
            cells: Vec::new(),
            pc: 0,
            open_base: 0,
            top: 0,
            open_valid: false,
            varargs,
            nvarargs,
        }
    }

    /// Read a static register; returns a range error for out-of-window access.
    pub fn read_reg(&self, index: usize) -> Result<Value, VmError> {
        if index >= self.max_registers {
            return Err(VmError::RegisterOutOfRange {
                index,
                max_registers: self.max_registers,
            });
        }
        Ok(self.regs[index].clone())
    }

    /// Write a static register; returns a range error for out-of-window access.
    pub fn write_reg(&mut self, index: usize, value: Value) -> Result<(), VmError> {
        if index >= self.max_registers {
            return Err(VmError::RegisterOutOfRange {
                index,
                max_registers: self.max_registers,
            });
        }
        self.regs[index] = value;
        Ok(())
    }

    /// Read logical address `addr`: static window first, then spill. A spill
    /// address beyond the current vector is logically nil (holes are allowed).
    pub fn read_addr(&self, addr: usize) -> Value {
        if addr < self.max_registers {
            self.regs[addr].clone()
        } else {
            self.spill
                .get(addr - self.max_registers)
                .cloned()
                .unwrap_or(Value::Nil)
        }
    }

    /// Write logical address `addr`: static window first, then growing spill.
    pub fn write_addr(&mut self, addr: usize, value: Value) {
        if addr < self.max_registers {
            self.regs[addr] = value;
        } else {
            let index = addr - self.max_registers;
            if index >= self.spill.len() {
                self.spill.resize(index + 1, Value::Nil);
            }
            self.spill[index] = value;
        }
    }

    /// Clear a logical address to nil without shrinking allocated spill.
    pub fn clear_addr(&mut self, addr: usize) {
        self.write_addr(addr, Value::Nil);
    }

    /// Fresh frames start with no active range (`open_base=0`, `top=0`).
    pub fn open_valid(&self) -> bool {
        self.open_valid
    }

    /// Number of values in the active range, or zero when none is active.
    pub fn open_len(&self) -> usize {
        if self.open_valid && self.top >= self.open_base {
            self.top - self.open_base
        } else {
            0
        }
    }

    /// Invalidate a consumed or intervened open range. `open_valid` is the
    /// only authorization bit; `open_base`/`top` become dead metadata.
    pub fn expire_open_range(&mut self) {
        self.open_valid = false;
    }

    /// Producer arming contract: values conceptually start at `base` and the
    /// exclusive end is `base + value_count`. An empty range still has a
    /// meaningful base.
    pub fn arm_open_range(&mut self, base: usize, value_count: usize) -> Result<(), VmError> {
        let top = base
            .checked_add(value_count)
            .ok_or(VmError::OpenRangeUnderflow {
                open_base: base,
                top: usize::MAX,
                pc: self.pc,
            })?;
        self.open_base = base;
        self.top = top;
        self.open_valid = true;
        Ok(())
    }

    /// Consumer guard in the mandated order:
    /// 1. `open_valid == true`
    /// 2. `open_base == expected_base`
    /// 3. `top >= open_base`
    ///
    /// No range values are read and no slots/tables are modified before all
    /// three checks succeed.
    pub fn check_open_consumer(&self, expected_base: usize) -> Result<(), VmError> {
        if !self.open_valid {
            return Err(VmError::OpenRangeNoActive { pc: self.pc });
        }
        if self.open_base != expected_base {
            return Err(VmError::OpenRangeBaseMismatch {
                expected: expected_base,
                found: self.open_base,
                pc: self.pc,
            });
        }
        if self.top < self.open_base {
            return Err(VmError::OpenRangeUnderflow {
                open_base: self.open_base,
                top: self.top,
                pc: self.pc,
            });
        }
        Ok(())
    }

    /// Consume an active open range for a consumer expecting `expected_base`.
    /// Values are copied before the range is invalidated; any rejected guard
    /// leaves the frame and its range unchanged.
    pub fn consume_open_range(&mut self, expected_base: usize) -> Result<Vec<Value>, VmError> {
        self.check_open_consumer(expected_base)?;
        let mut values = Vec::with_capacity(self.top - self.open_base);
        for addr in self.open_base..self.top {
            values.push(self.read_addr(addr));
        }
        self.expire_open_range();
        Ok(values)
    }

    /// Snapshot with the function's *current* dynamic environment.
    pub fn snapshot(&self) -> FrameSnapshot {
        FrameSnapshot {
            prototype_index: self.prototype_index,
            pc: self.pc,
            regs: self.regs.clone(),
            spill: self.spill.clone(),
            open_base: self.open_base,
            top: self.top,
            open_valid: self.open_valid,
            nvarargs: self.nvarargs,
            varargs: self.varargs.clone(),
            environment: self.function.environment(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Table;
    use std::rc::Rc;

    fn root_function() -> FunctionRef {
        FunctionRef::root(0, Table::new())
    }

    #[test]
    fn fresh_frame_initializes_registers_params_explicit_varargs_and_open_state() {
        let function = root_function();
        let args = [
            Value::Number(1.0),
            Value::Nil,
            Value::from_text("extra"),
            Value::Nil,
        ];
        let frame = Frame::new(7, 4, 2, true, function.clone(), &args);
        assert_eq!(frame.prototype_index, 7);
        assert_eq!(frame.max_registers, 4);
        assert_eq!(frame.regs.len(), 4);
        assert_eq!(frame.regs[0], Value::Number(1.0));
        assert_eq!(frame.regs[1], Value::Nil);
        assert_eq!(frame.regs[2], Value::Nil);
        assert_eq!(frame.regs[3], Value::Nil);
        assert_eq!(
            frame.varargs,
            Some(vec![Value::from_text("extra"), Value::Nil])
        );
        assert_eq!(frame.nvarargs, 2);
        assert_eq!(frame.pc, 0);
        assert_eq!(frame.open_base, 0);
        assert_eq!(frame.top, 0);
        assert!(!frame.open_valid);
        assert!(!frame.open_valid());
        assert_eq!(frame.open_len(), 0);
        assert!(frame.spill.is_empty());
        let snapshot = frame.snapshot();
        assert_eq!(snapshot.varargs.as_ref().map(Vec::len), Some(2));
        assert_eq!(snapshot.nvarargs, 2);
        assert!(Rc::ptr_eq(&snapshot.environment, &function.environment()));

        // Fewer arguments than parameters pad with nil; no varargs.
        let non_vararg = Frame::new(0, 3, 2, false, root_function(), &[Value::Boolean(true)]);
        assert_eq!(non_vararg.regs[0], Value::Boolean(true));
        assert_eq!(non_vararg.regs[1], Value::Nil);
        assert_eq!(non_vararg.varargs, None);
        assert_eq!(non_vararg.nvarargs, 0);

        // A vararg function with no extra arguments still has an empty array.
        let empty_vararg = Frame::new(0, 2, 1, true, root_function(), &[Value::Nil]);
        assert_eq!(empty_vararg.varargs, Some(Vec::new()));
        assert_eq!(empty_vararg.nvarargs, 0);
    }

    #[test]
    fn static_register_helpers_enforce_the_window() {
        let mut frame = Frame::new(0, 2, 0, false, root_function(), &[]);
        frame.write_reg(0, Value::Number(5.0)).unwrap();
        frame.write_reg(1, Value::Nil).unwrap();
        assert_eq!(frame.read_reg(0).unwrap(), Value::Number(5.0));
        assert_eq!(frame.read_reg(1).unwrap(), Value::Nil);
        assert_eq!(
            frame.read_reg(2).unwrap_err(),
            VmError::RegisterOutOfRange {
                index: 2,
                max_registers: 2
            }
        );
        assert_eq!(
            frame.write_reg(2, Value::Number(1.0)).unwrap_err(),
            VmError::RegisterOutOfRange {
                index: 2,
                max_registers: 2
            }
        );
        assert_eq!(
            frame.read_reg(2).unwrap_err().class(),
            "register_out_of_range"
        );
    }

    #[test]
    fn spill_addresses_grow_with_explicit_nil_holes() {
        let mut frame = Frame::new(0, 2, 0, false, root_function(), &[]);
        frame.write_addr(2, Value::from_text("a"));
        assert_eq!(frame.spill.len(), 1);
        assert_eq!(frame.spill[0], Value::from_text("a"));
        frame.write_addr(5, Value::from_text("b"));
        assert_eq!(frame.spill.len(), 4);
        assert_eq!(frame.spill[1], Value::Nil);
        assert_eq!(frame.spill[2], Value::Nil);
        assert_eq!(frame.spill[3], Value::from_text("b"));
        assert_eq!(frame.read_addr(3), Value::Nil);
        assert_eq!(frame.read_addr(6), Value::Nil);
        assert_eq!(frame.read_addr(0), Value::Nil);

        frame.write_addr(2, Value::Nil);
        frame.clear_addr(5);
        assert_eq!(frame.read_addr(2), Value::Nil);
        assert_eq!(frame.read_addr(5), Value::Nil);
        // Clearing does not shrink or fabricate values; holes stay nil.
        assert_eq!(frame.spill.len(), 4);

        frame.write_addr(0, Value::Number(9.0));
        assert_eq!(frame.read_addr(0), Value::Number(9.0));
    }

    #[test]
    fn open_range_consumption_uses_explicit_counts_and_preserves_nils() {
        let mut frame = Frame::new(0, 2, 0, false, root_function(), &[]);
        frame.write_addr(1, Value::from_text("static-tail"));
        frame.write_addr(2, Value::Nil);
        frame.write_addr(3, Value::from_text("middle"));
        frame.write_addr(4, Value::Nil);

        // Range [1, 5) spans one static register and three spill slots,
        // including a leading and trailing nil.
        frame.arm_open_range(1, 4).unwrap();
        assert!(frame.open_valid());
        assert_eq!(frame.open_base, 1);
        assert_eq!(frame.top, 5);
        assert_eq!(frame.open_len(), 4);
        let values = frame.consume_open_range(1).unwrap();
        assert_eq!(
            values,
            vec![
                Value::from_text("static-tail"),
                Value::Nil,
                Value::from_text("middle"),
                Value::Nil,
            ]
        );
        assert!(!frame.open_valid());
        assert_eq!(frame.open_len(), 0);
        // Consuming clears only the validity flag; slots remain readable
        // through address helpers until overwritten or SETLIST-cleared.
        assert_eq!(frame.read_addr(3), Value::from_text("middle"));

        // Zero values and one nil are distinguishable by explicit count.
        frame.arm_open_range(2, 0).unwrap();
        assert_eq!(frame.open_len(), 0);
        assert_eq!(frame.consume_open_range(2).unwrap(), Vec::<Value>::new());
        frame.arm_open_range(2, 1).unwrap();
        assert_eq!(frame.open_len(), 1);
        assert_eq!(frame.consume_open_range(2).unwrap(), vec![Value::Nil]);
    }

    #[test]
    fn consumer_guard_order_is_active_then_exact_base_then_underflow() {
        let mut frame = Frame::new(0, 2, 0, false, root_function(), &[]);
        frame.pc = 9;

        // 1. No active range wins over base mismatch.
        assert_eq!(
            frame.check_open_consumer(5).unwrap_err(),
            VmError::OpenRangeNoActive { pc: 9 }
        );
        assert_eq!(
            frame.consume_open_range(5).unwrap_err(),
            VmError::OpenRangeNoActive { pc: 9 }
        );
        assert!(!frame.open_valid);
        assert_eq!(frame.top, 0);

        // 2. Base mismatch wins over underflow and leaves state untouched.
        frame.arm_open_range(4, 1).unwrap();
        frame.top = 3;
        assert_eq!(
            frame.check_open_consumer(5).unwrap_err(),
            VmError::OpenRangeBaseMismatch {
                expected: 5,
                found: 4,
                pc: 9
            }
        );
        assert!(frame.open_valid);
        assert_eq!(frame.open_base, 4);
        assert_eq!(frame.top, 3);

        // 3. With the exact base, underflow is reported and state preserved.
        assert_eq!(
            frame.consume_open_range(4).unwrap_err(),
            VmError::OpenRangeUnderflow {
                open_base: 4,
                top: 3,
                pc: 9
            }
        );
        assert!(frame.open_valid);
        assert_eq!(frame.open_base, 4);
        assert_eq!(frame.top, 3);

        // The deterministic error strings match section 5.3.1 / 7.5.
        assert_eq!(
            VmError::OpenRangeNoActive { pc: 0 }.to_string(),
            "artex vm: invalid bytecode: no active open range"
        );
        assert_eq!(
            VmError::OpenRangeBaseMismatch {
                expected: 1,
                found: 0,
                pc: 0
            }
            .to_string(),
            "artex vm: invalid bytecode: open range base mismatch"
        );
        assert_eq!(
            VmError::OpenRangeUnderflow {
                open_base: 1,
                top: 0,
                pc: 0
            }
            .to_string(),
            "artex vm: invalid bytecode: open range underflow"
        );

        // Expiring makes an otherwise matching consumer fail as no-active.
        frame.expire_open_range();
        assert_eq!(
            frame.check_open_consumer(4).unwrap_err(),
            VmError::OpenRangeNoActive { pc: 9 }
        );
    }

    #[test]
    fn open_range_base_is_meaningful_for_empty_ranges() {
        let mut frame = Frame::new(0, 2, 0, false, root_function(), &[]);
        frame.arm_open_range(3, 0).unwrap();
        assert!(frame.open_valid());
        assert_eq!(frame.top, 3);
        // Exact base match required even for an empty range.
        assert_eq!(
            frame.check_open_consumer(2).unwrap_err(),
            VmError::OpenRangeBaseMismatch {
                expected: 2,
                found: 3,
                pc: 0
            }
        );
        frame.check_open_consumer(3).unwrap();
        assert_eq!(frame.consume_open_range(3).unwrap(), Vec::<Value>::new());
        assert!(!frame.open_valid());
        // Already-consumed range is no-active, not a base mismatch.
        assert_eq!(
            frame.check_open_consumer(3).unwrap_err(),
            VmError::OpenRangeNoActive { pc: 0 }
        );
    }

    #[test]
    fn snapshot_tracks_the_functions_current_environment() {
        let environment_one = Table::new();
        let environment_two = Table::new();
        let function = FunctionRef::root(0, environment_one.clone());
        let mut frame = Frame::new(0, 1, 0, false, function.clone(), &[]);
        frame.write_addr(1, Value::Number(2.0));
        frame.arm_open_range(1, 1).unwrap();
        assert!(Rc::ptr_eq(&frame.snapshot().environment, &environment_one));
        function.set_environment(environment_two.clone());
        let snapshot = frame.snapshot();
        assert!(Rc::ptr_eq(&snapshot.environment, &environment_two));
        assert_eq!(snapshot.spill, vec![Value::Number(2.0)]);
        assert!(snapshot.open_valid);
        assert_eq!(snapshot.top, 2);
    }
}
