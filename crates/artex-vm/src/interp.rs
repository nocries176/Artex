//! Rust reference interpreter for milestone 4.4's supported instruction set.
//!
//! Dispatch fetches already-decoded `(opcode, A, B, C)` records, expires any
//! active open range before every supported non-consumer instruction, and
//! stops before the first structurally valid instruction outside 4.4's
//! execution subset (today every prototype ends in such a terminator, e.g.
//! `RETURN`). `VARARG` is a pure producer; `SETLIST` is the only supported
//! open-range consumer.

use artex_bytecode::{Constant, Opcode};

use crate::error::VmError;
use crate::frame::{Frame, FrameSnapshot};
use crate::loader::{DecodedInstruction, LoadedModule, LoadedPrototype};
use crate::value::{
    arithmetic, concat, index_get, index_set, length, less_equal, less_than, logical_not,
    lua_equal, table_get, table_set, to_number, unary_minus, ArithmeticOp, FunctionRef, Table,
    TableRef, Value,
};

/// Result of executing a root frame until an unsupported opcode or an error.
#[derive(Clone, Debug)]
pub enum RunOutcome {
    /// The next instruction is structurally valid but belongs to a later
    /// milestone. The snapshot is taken before that instruction executes.
    Unsupported {
        opcode: Opcode,
        pc: usize,
        snapshot: FrameSnapshot,
    },
    /// A supported instruction raised a Lua-compatible error. The snapshot
    /// reflects state after range expiry and any writes before the error.
    Error {
        error: VmError,
        snapshot: FrameSnapshot,
    },
}

impl RunOutcome {
    pub fn snapshot(&self) -> &FrameSnapshot {
        match self {
            Self::Unsupported { snapshot, .. } | Self::Error { snapshot, .. } => snapshot,
        }
    }

    pub fn error(&self) -> Option<&VmError> {
        match self {
            Self::Error { error, .. } => Some(error),
            Self::Unsupported { .. } => None,
        }
    }

    pub fn unsupported_opcode(&self) -> Option<Opcode> {
        match self {
            Self::Unsupported { opcode, .. } => Some(*opcode),
            Self::Error { .. } => None,
        }
    }
}

/// Whether an opcode is executable in milestone 4.4.
pub fn is_supported_opcode(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::Move
            | Opcode::LoadK
            | Opcode::LoadNil
            | Opcode::LoadBool
            | Opcode::NewTable
            | Opcode::GetTable
            | Opcode::SetTable
            | Opcode::GetGlobal
            | Opcode::SetGlobal
            | Opcode::Add
            | Opcode::Sub
            | Opcode::Mul
            | Opcode::Div
            | Opcode::Mod
            | Opcode::Pow
            | Opcode::Concat
            | Opcode::Eq
            | Opcode::Ne
            | Opcode::Lt
            | Opcode::Le
            | Opcode::Unm
            | Opcode::Not
            | Opcode::Len
            | Opcode::Jmp
            | Opcode::JmpIf
            | Opcode::JmpIfNot
            | Opcode::Vararg
            | Opcode::ForPrep
            | Opcode::ForLoop
            | Opcode::SetList
    )
}

/// Reference interpreter over a validated, pre-decoded module.
pub struct Interpreter {
    module: LoadedModule,
}

impl Interpreter {
    pub fn new(module: LoadedModule) -> Self {
        Self { module }
    }

    pub fn module(&self) -> &LoadedModule {
        &self.module
    }

    /// Execute a root prototype with a fresh function/environment and no args.
    pub fn execute_root(
        &self,
        proto_index: usize,
        environment: TableRef,
    ) -> Result<RunOutcome, VmError> {
        let function = FunctionRef::root(proto_index, environment);
        self.execute_function(&function, &[])
    }

    /// Execute a previously created root function (allowing external
    /// `setfenv` before execution) with explicit arguments.
    pub fn execute_function(
        &self,
        function: &FunctionRef,
        args: &[Value],
    ) -> Result<RunOutcome, VmError> {
        let proto_index = function
            .root_proto_index()
            .ok_or_else(|| VmError::Host("cannot execute a host function as a root".to_string()))?;
        let proto = self
            .module
            .prototypes
            .get(proto_index)
            .ok_or_else(|| VmError::Host(format!("unknown prototype index {proto_index}")))?;
        let mut frame = Frame::new(
            proto_index,
            usize::from(proto.max_registers),
            usize::from(proto.param_count),
            proto.is_vararg,
            function.clone(),
            args,
        );
        Ok(self.run_frame(&mut frame))
    }

    /// Run an already-created frame. Exposed so tests and later milestones can
    /// prepare frame state (for example an active open range) before dispatch.
    pub fn run_frame(&self, frame: &mut Frame) -> RunOutcome {
        let proto = &self.module.prototypes[frame.prototype_index];
        loop {
            let pc = frame.pc;
            let Some(instruction) = proto.code.get(pc).copied() else {
                return RunOutcome::Error {
                    error: VmError::Host(format!(
                        "program counter {pc} out of range for prototype {}",
                        frame.prototype_index
                    )),
                    snapshot: frame.snapshot(),
                };
            };
            if !is_supported_opcode(instruction.opcode) {
                return RunOutcome::Unsupported {
                    opcode: instruction.opcode,
                    pc,
                    snapshot: frame.snapshot(),
                };
            }

            // Every supported non-consumer instruction invalidates an active
            // range before it executes. `SETLIST` is the only supported
            // consumer and performs its own ordered guards; `VARARG` expires
            // any intervening range here and then arms its fresh range.
            if instruction.opcode != Opcode::SetList {
                frame.expire_open_range();
            }

            let mut next_pc = pc + 1;
            let result = self.execute_instruction(frame, proto, instruction, &mut next_pc);
            if let Err(error) = result {
                return RunOutcome::Error {
                    error,
                    snapshot: frame.snapshot(),
                };
            }
            frame.pc = next_pc;
        }
    }

    fn execute_instruction(
        &self,
        frame: &mut Frame,
        proto: &LoadedPrototype,
        instruction: DecodedInstruction,
        next_pc: &mut usize,
    ) -> Result<(), VmError> {
        let a = usize::from(instruction.a);
        let b = usize::from(instruction.b);
        let c = usize::from(instruction.c);
        match instruction.opcode {
            Opcode::Move => {
                let value = frame.read_reg(b)?;
                frame.write_reg(a, value)?;
            }
            Opcode::LoadK => {
                let index = usize::from(instruction.bx());
                debug_assert!(index < self.module.constants.len());
                let value = self.module.constant_value(index);
                frame.write_reg(a, value)?;
            }
            Opcode::LoadNil => {
                for offset in 0..b {
                    frame.write_reg(a + offset, Value::Nil)?;
                }
            }
            Opcode::LoadBool => {
                frame.write_reg(a, Value::Boolean(b != 0))?;
                if c == 1 {
                    *next_pc += 1;
                }
            }
            Opcode::GetGlobal => {
                let name = self.global_name(instruction)?;
                let environment = frame.function.environment();
                // Ordinary host indexing invokes __index metamethods; the
                // environment is looked up dynamically for every instruction.
                let value = table_get(&environment, &name)?;
                frame.write_reg(a, value)?;
            }
            Opcode::SetGlobal => {
                let name = self.global_name(instruction)?;
                let value = frame.read_reg(a)?;
                let environment = frame.function.environment();
                // Ordinary host newindex semantics invoke __newindex.
                table_set(&environment, name, value)?;
            }
            Opcode::Add => self.binary_arithmetic(frame, instruction, ArithmeticOp::Add)?,
            Opcode::Sub => self.binary_arithmetic(frame, instruction, ArithmeticOp::Sub)?,
            Opcode::Mul => self.binary_arithmetic(frame, instruction, ArithmeticOp::Mul)?,
            Opcode::Div => self.binary_arithmetic(frame, instruction, ArithmeticOp::Div)?,
            Opcode::Mod => self.binary_arithmetic(frame, instruction, ArithmeticOp::Mod)?,
            Opcode::Pow => self.binary_arithmetic(frame, instruction, ArithmeticOp::Pow)?,
            Opcode::Concat => {
                let left = frame.read_reg(b)?;
                let right = frame.read_reg(c)?;
                let value = concat(&left, &right)?;
                frame.write_reg(a, value)?;
            }
            Opcode::Eq => {
                let left = frame.read_reg(b)?;
                let right = frame.read_reg(c)?;
                let equal = lua_equal(&left, &right)?;
                frame.write_reg(a, Value::Boolean(equal))?;
            }
            Opcode::Ne => {
                let left = frame.read_reg(b)?;
                let right = frame.read_reg(c)?;
                let equal = lua_equal(&left, &right)?;
                frame.write_reg(a, Value::Boolean(!equal))?;
            }
            Opcode::Lt => {
                let left = frame.read_reg(b)?;
                let right = frame.read_reg(c)?;
                let value = less_than(&left, &right)?;
                frame.write_reg(a, Value::Boolean(value))?;
            }
            Opcode::Le => {
                let left = frame.read_reg(b)?;
                let right = frame.read_reg(c)?;
                let value = less_equal(&left, &right)?;
                frame.write_reg(a, Value::Boolean(value))?;
            }
            Opcode::Unm => {
                let value = frame.read_reg(b)?;
                let result = unary_minus(&value)?;
                frame.write_reg(a, result)?;
            }
            Opcode::Not => {
                let value = frame.read_reg(b)?;
                frame.write_reg(a, logical_not(&value))?;
            }
            Opcode::Len => {
                let value = frame.read_reg(b)?;
                let result = length(&value)?;
                frame.write_reg(a, result)?;
            }
            Opcode::NewTable => {
                frame.write_reg(a, Value::Table(Table::new()))?;
            }
            Opcode::GetTable => {
                let table = frame.read_reg(b)?;
                let key = frame.read_reg(c)?;
                let value = index_get(&table, &key)?;
                frame.write_reg(a, value)?;
            }
            Opcode::SetTable => {
                let table = frame.read_reg(a)?;
                let key = frame.read_reg(b)?;
                let value = frame.read_reg(c)?;
                index_set(&table, key, value)?;
            }
            Opcode::Jmp => {
                *next_pc = self.jump_target(frame.pc, instruction.sbx())?;
            }
            Opcode::JmpIf => {
                if frame.read_reg(a)? != Value::Nil && frame.read_reg(a)? != Value::Boolean(false) {
                    *next_pc = self.jump_target(frame.pc, instruction.sbx())?;
                }
            }
            Opcode::JmpIfNot => {
                let value = frame.read_reg(a)?;
                if value == Value::Nil || value == Value::Boolean(false) {
                    *next_pc = self.jump_target(frame.pc, instruction.sbx())?;
                }
            }
            Opcode::ForPrep => {
                self.execute_forprep(frame, a, instruction.sbx(), next_pc)?;
            }
            Opcode::ForLoop => {
                self.execute_forloop(frame, a, instruction.sbx(), next_pc)?;
            }
            Opcode::Vararg => {
                self.execute_vararg(frame, a, b)?;
            }
            Opcode::SetList => {
                self.execute_setlist(frame, a, b, c)?;
            }
            _ => unreachable!("run_frame filters unsupported opcodes before dispatch"),
        }
        let _ = proto;
        Ok(())
    }

    fn binary_arithmetic(
        &self,
        frame: &mut Frame,
        instruction: DecodedInstruction,
        op: ArithmeticOp,
    ) -> Result<(), VmError> {
        let left = frame.read_reg(usize::from(instruction.b))?;
        let right = frame.read_reg(usize::from(instruction.c))?;
        let result = arithmetic(op, &left, &right)?;
        frame.write_reg(usize::from(instruction.a), result)
    }

    fn jump_target(&self, pc: usize, sbx: i16) -> Result<usize, VmError> {
        let target = pc as isize + 1 + isize::from(sbx);
        usize::try_from(target)
            .map_err(|_| VmError::Host(format!("jump target {target} is out of range")))
    }

    fn for_number(value: &Value, which: &'static str) -> Result<f64, VmError> {
        to_number(value).ok_or(VmError::ForNumber { which })
    }

    fn execute_forprep(
        &self,
        frame: &mut Frame,
        a: usize,
        sbx: i16,
        next_pc: &mut usize,
    ) -> Result<(), VmError> {
        // Lua 5.1 numeric-for conversion accepts numbers and numeric strings
        // and rewrites the converted controls in place.
        let init_value = frame.read_reg(a)?;
        let init = Self::for_number(&init_value, "initial value")?;
        frame.write_reg(a, Value::Number(init))?;

        let limit_value = frame.read_reg(a + 1)?;
        let limit = Self::for_number(&limit_value, "limit")?;
        frame.write_reg(a + 1, Value::Number(limit))?;

        let step_value = frame.read_reg(a + 2)?;
        let step = Self::for_number(&step_value, "step")?;
        frame.write_reg(a + 2, Value::Number(step))?;

        let initial_test = if step > 0.0 {
            init <= limit
        } else {
            limit <= init
        };
        if !initial_test {
            *next_pc = self.jump_target(frame.pc, sbx)?;
        }
        Ok(())
    }

    fn execute_forloop(
        &self,
        frame: &mut Frame,
        a: usize,
        sbx: i16,
        next_pc: &mut usize,
    ) -> Result<(), VmError> {
        // Host expressions: `R[A] = R[A] + R[A+2]`, then the same step-sign
        // comparison Lua 5.1 performs on the already-converted controls.
        let index_value = frame.read_reg(a)?;
        let step_value = frame.read_reg(a + 2)?;
        let next_index = arithmetic(ArithmeticOp::Add, &index_value, &step_value)?;
        frame.write_reg(a, next_index.clone())?;
        let limit_value = frame.read_reg(a + 1)?;
        let positive_step = less_than(&Value::Number(0.0), &step_value)?;
        let continue_loop = if positive_step {
            less_equal(&next_index, &limit_value)?
        } else {
            less_equal(&limit_value, &next_index)?
        };
        if continue_loop {
            *next_pc = self.jump_target(frame.pc, sbx)?;
        }
        Ok(())
    }

    fn execute_vararg(&self, frame: &mut Frame, a: usize, b: usize) -> Result<(), VmError> {
        let count = match b {
            0 => frame.nvarargs,
            1 => 0,
            _ => b - 1,
        };
        let values: Vec<Value> = (0..count)
            .map(|index| {
                frame
                    .varargs
                    .as_ref()
                    .and_then(|varargs| varargs.get(index))
                    .cloned()
                    .unwrap_or(Value::Nil)
            })
            .collect();
        for (offset, value) in values.into_iter().enumerate() {
            frame.write_addr(a + offset, value);
        }
        frame.arm_open_range(a, count)
    }

    fn execute_setlist(
        &self,
        frame: &mut Frame,
        a: usize,
        b: usize,
        c: usize,
    ) -> Result<(), VmError> {
        // 1. Defensive canonical-placement recheck before any range guard or
        //    read/mutation of table, key or source slots.
        if !(a < b && c < b && a != c) {
            return Err(VmError::SetListOperands { a, b, c });
        }
        // 2. Ordered open-range guard: active -> exact base -> non-underflow.
        frame.check_open_consumer(b)?;
        // 3. Capture table and starting key, then validate the key before any
        //    write or clear.
        let table_value = frame.read_reg(a)?;
        let key_value = frame.read_reg(c)?;
        let key = match key_value {
            Value::Number(number)
                if number.is_finite() && number >= 1.0 && number.fract() == 0.0 =>
            {
                number
            }
            _ => {
                return Err(VmError::SetListBase { pc: frame.pc });
            }
        };
        let Value::Table(table) = table_value else {
            return Err(VmError::index(table_value.type_name()));
        };

        let count = frame.top - b;
        for offset in 0..count {
            let addr = b + offset;
            let value = frame.read_addr(addr);
            table_set(&table, Value::Number(key + offset as f64), value)?;
            frame.clear_addr(addr);
        }
        frame.top = b;
        frame.open_valid = false;
        Ok(())
    }

    fn global_name(&self, instruction: DecodedInstruction) -> Result<Value, VmError> {
        let index = usize::from(instruction.bx());
        match self.module.constants.get(index) {
            Some(Constant::String(bytes)) => Ok(Value::string(bytes.clone())),
            _ => Err(VmError::Host(format!(
                "global name constant {index} is not a string"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::LoadedModule;
    use crate::value::Table;
    use artex_bytecode::{Constant, Instruction, Module, Prototype, RootPrototype};
    use std::cell::RefCell;
    use std::rc::Rc;

    fn inst(opcode: Opcode, a: u8, b: u8, c: u8) -> Instruction {
        Instruction::new(opcode, a, b, c).unwrap()
    }

    fn inst_bx(opcode: Opcode, a: u8, bx: u16) -> Instruction {
        Instruction::with_bx(opcode, a, bx).unwrap()
    }

    fn inst_sbx(opcode: Opcode, a: u8, sbx: i16) -> Instruction {
        Instruction::with_sbx(opcode, a, sbx).unwrap()
    }

    fn vararg_module(
        constants: Vec<Constant>,
        code: Vec<Instruction>,
        max_registers: u8,
    ) -> Module {
        Module::new(
            constants,
            vec![Prototype {
                param_count: 0,
                is_vararg: true,
                max_registers,
                upvalues: Vec::new(),
                code,
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        )
    }

    fn return_none() -> Instruction {
        inst(Opcode::Return, 0, 1, 0)
    }

    fn module_with_constant_code(
        constants: Vec<Constant>,
        code: Vec<Instruction>,
        max_registers: u8,
    ) -> Module {
        Module::new(
            constants,
            vec![Prototype {
                param_count: 0,
                is_vararg: false,
                max_registers,
                upvalues: Vec::new(),
                code,
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        )
    }

    fn execute(module: Module, env: TableRef, args: &[Value]) -> RunOutcome {
        let loaded = LoadedModule::from_module(module).unwrap();
        let interpreter = Interpreter::new(loaded);
        let function = FunctionRef::root(0, env);
        interpreter.execute_function(&function, args).unwrap()
    }

    fn execute_without_args(module: Module) -> RunOutcome {
        execute(module, Table::new(), &[])
    }

    fn expect_unsupported(outcome: &RunOutcome) -> (Opcode, usize, &FrameSnapshot) {
        match outcome {
            RunOutcome::Unsupported {
                opcode,
                pc,
                snapshot,
            } => (*opcode, *pc, snapshot),
            RunOutcome::Error { error, .. } => panic!("unexpected VM error: {error}"),
        }
    }

    fn expect_error(outcome: &RunOutcome) -> (&VmError, &FrameSnapshot) {
        match outcome {
            RunOutcome::Error { error, snapshot } => (error, snapshot),
            RunOutcome::Unsupported { opcode, pc, .. } => {
                panic!("expected VM error, stopped at {opcode:?} pc {pc}")
            }
        }
    }

    fn arithmetic_fixture(opcode: Opcode, left: Constant, right: Constant) -> RunOutcome {
        execute_without_args(module_with_constant_code(
            vec![left, right],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(opcode, 2, 0, 1),
                return_none(),
            ],
            3,
        ))
    }

    fn arithmetic_result(outcome: &RunOutcome) -> f64 {
        let (opcode, pc, snapshot) = expect_unsupported(outcome);
        assert_eq!(opcode, Opcode::Return);
        assert_eq!(pc, 3);
        match &snapshot.regs[2] {
            Value::Number(value) => *value,
            other => panic!("expected numeric result, got {other:?}"),
        }
    }

    #[test]
    fn move_copies_a_register_without_erasing_the_source() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![Constant::Number(7.0)],
            vec![
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Move, 2, 1, 0),
                return_none(),
            ],
            3,
        ));
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 2));
        assert_eq!(snapshot.regs[1], Value::Number(7.0));
        assert_eq!(snapshot.regs[2], Value::Number(7.0));
    }

    #[test]
    fn loadk_loads_each_constant_kind_exactly() {
        let nan_bits = 0x7ff8_0000_0000_1234u64;
        let constants = vec![
            Constant::Nil,
            Constant::Boolean(false),
            Constant::Boolean(true),
            Constant::Number(1.5),
            Constant::Number(-0.0),
            Constant::Number(f64::INFINITY),
            Constant::Number(f64::from_bits(nan_bits)),
            Constant::Number(f64::from_bits(1)),
            Constant::String(b"s\0\xff".to_vec()),
        ];
        let mut code: Vec<Instruction> = (0..constants.len())
            .map(|index| inst_bx(Opcode::LoadK, index as u8, index as u16))
            .collect();
        code.push(return_none());
        let outcome = execute_without_args(module_with_constant_code(constants.clone(), code, 9));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Nil);
        assert_eq!(snapshot.regs[1], Value::Boolean(false));
        assert_eq!(snapshot.regs[2], Value::Boolean(true));
        assert_eq!(snapshot.regs[3], Value::Number(1.5));
        assert_eq!(snapshot.regs[4], Value::Number(-0.0));
        assert_eq!(snapshot.regs[5], Value::Number(f64::INFINITY));
        match &snapshot.regs[6] {
            Value::Number(value) => {
                assert!(value.is_nan());
                assert_eq!(value.to_bits(), nan_bits);
            }
            other => panic!("expected NaN, got {other:?}"),
        }
        match &snapshot.regs[7] {
            Value::Number(value) => assert_eq!(value.to_bits(), 1),
            other => panic!("expected subnormal, got {other:?}"),
        }
        assert_eq!(snapshot.regs[8], Value::string(b"s\0\xff".to_vec()));
    }

    #[test]
    fn loadnil_clears_the_exact_register_span_ae_to_ae_plus_b_minus_one() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![
                Constant::Number(1.0),
                Constant::Number(2.0),
                Constant::Number(3.0),
            ],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 2),
                inst(Opcode::LoadNil, 0, 2, 0),
                return_none(),
            ],
            3,
        ));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Nil);
        assert_eq!(snapshot.regs[1], Value::Nil);
        assert_eq!(snapshot.regs[2], Value::Number(3.0));
    }

    #[test]
    fn loadbool_sets_boolean_and_c1_skips_the_next_instruction() {
        let module = module_with_constant_code(
            vec![Constant::Number(99.0)],
            vec![
                inst(Opcode::LoadBool, 0, 1, 0),
                inst(Opcode::LoadBool, 1, 0, 0),
                inst(Opcode::LoadBool, 2, 1, 1),
                inst_bx(Opcode::LoadK, 3, 0),
                return_none(),
            ],
            4,
        );
        let outcome = execute_without_args(module);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 4));
        assert_eq!(snapshot.regs[0], Value::Boolean(true));
        assert_eq!(snapshot.regs[1], Value::Boolean(false));
        assert_eq!(snapshot.regs[2], Value::Boolean(true));
        // LOADK at pc 3 was skipped.
        assert_eq!(snapshot.regs[3], Value::Nil);
    }

    #[test]
    fn getglobal_and_setglobal_use_the_current_function_environment() {
        let env = Table::new();
        env.borrow_mut()
            .raw_set(Value::from_text("x"), Value::Number(41.0))
            .unwrap();
        env.borrow_mut()
            .raw_set(Value::from_text("missing"), Value::Nil)
            .unwrap();
        let module = module_with_constant_code(
            vec![
                Constant::String(b"x".to_vec()),
                Constant::String(b"y".to_vec()),
                Constant::String(b"missing".to_vec()),
            ],
            vec![
                inst_bx(Opcode::GetGlobal, 0, 0),
                inst_bx(Opcode::GetGlobal, 1, 2),
                inst(Opcode::Add, 2, 0, 0),
                inst_bx(Opcode::SetGlobal, 2, 1),
                return_none(),
            ],
            3,
        );
        let outcome = execute(module, env.clone(), &[]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Number(41.0));
        assert_eq!(snapshot.regs[1], Value::Nil);
        assert_eq!(snapshot.regs[2], Value::Number(82.0));
        assert_eq!(
            env.borrow().raw_get(&Value::from_text("y")),
            Value::Number(82.0)
        );
        assert!(Rc::ptr_eq(&snapshot.environment, &env));
    }

    #[test]
    fn globals_observe_external_setfenv_between_calls_and_never_cache_environment() {
        let env_one = Table::new();
        env_one
            .borrow_mut()
            .raw_set(Value::from_text("x"), Value::Number(1.0))
            .unwrap();
        let env_two = Table::new();
        env_two
            .borrow_mut()
            .raw_set(Value::from_text("x"), Value::Number(2.0))
            .unwrap();
        let env_three = Table::new();
        env_three
            .borrow_mut()
            .raw_set(Value::from_text("x"), Value::Number(3.0))
            .unwrap();

        let module = module_with_constant_code(
            vec![
                Constant::String(b"x".to_vec()),
                Constant::String(b"out".to_vec()),
            ],
            vec![
                inst_bx(Opcode::GetGlobal, 0, 0),
                inst_bx(Opcode::SetGlobal, 0, 1),
                return_none(),
            ],
            1,
        );
        let interpreter = Interpreter::new(LoadedModule::from_module(module).unwrap());
        let function = FunctionRef::root(0, env_one.clone());

        // First call: reads env_one, writes its `out`.
        let first = interpreter.execute_function(&function, &[]).unwrap();
        assert!(matches!(first, RunOutcome::Unsupported { .. }));
        assert_eq!(
            env_one.borrow().raw_get(&Value::from_text("out")),
            Value::Number(1.0)
        );

        // External setfenv equivalent between calls; env_one must not be reused.
        function.set_environment(env_two.clone());
        let second = interpreter.execute_function(&function, &[]).unwrap();
        assert!(matches!(second, RunOutcome::Unsupported { .. }));
        assert_eq!(
            env_two.borrow().raw_get(&Value::from_text("out")),
            Value::Number(2.0)
        );

        // A manually modified environment table is observed dynamically too.
        env_three
            .borrow_mut()
            .raw_set(Value::from_text("x"), Value::Number(30.0))
            .unwrap();
        function.set_environment(env_three.clone());
        let third = interpreter.execute_function(&function, &[]).unwrap();
        assert!(matches!(third, RunOutcome::Unsupported { .. }));
        assert_eq!(
            env_three.borrow().raw_get(&Value::from_text("out")),
            Value::Number(30.0)
        );
        assert_eq!(
            env_one.borrow().raw_get(&Value::from_text("out")),
            Value::Number(1.0)
        );
        assert_eq!(
            env_two.borrow().raw_get(&Value::from_text("out")),
            Value::Number(2.0)
        );
    }

    #[test]
    fn globals_honor_environment_index_and_newindex_metamethods() {
        let fallback = Table::new();
        fallback
            .borrow_mut()
            .raw_set(Value::from_text("x"), Value::Number(5.0))
            .unwrap();
        let proxy_mt = Table::new();
        proxy_mt
            .borrow_mut()
            .raw_set(Value::from_text("__index"), Value::Table(fallback.clone()))
            .unwrap();
        let proxy = Table::new();
        proxy.borrow_mut().set_metatable(Some(proxy_mt));

        let module = module_with_constant_code(
            vec![Constant::String(b"x".to_vec())],
            vec![inst_bx(Opcode::GetGlobal, 0, 0), return_none()],
            1,
        );
        let outcome = execute(module, proxy, &[]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Number(5.0));

        // __newindex table redirect for SETGLOBAL.
        let target = Table::new();
        let write_mt = Table::new();
        write_mt
            .borrow_mut()
            .raw_set(Value::from_text("__newindex"), Value::Table(target.clone()))
            .unwrap();
        let write_proxy = Table::new();
        write_proxy.borrow_mut().set_metatable(Some(write_mt));
        let write_module = module_with_constant_code(
            vec![Constant::String(b"out".to_vec()), Constant::Number(8.0)],
            vec![
                inst_bx(Opcode::LoadK, 0, 1),
                inst_bx(Opcode::SetGlobal, 0, 0),
                return_none(),
            ],
            1,
        );
        let write_outcome = execute(write_module, write_proxy.clone(), &[]);
        expect_unsupported(&write_outcome);
        assert_eq!(
            target.borrow().raw_get(&Value::from_text("out")),
            Value::Number(8.0)
        );
        assert_eq!(
            write_proxy.borrow().raw_get(&Value::from_text("out")),
            Value::Nil
        );
    }

    #[test]
    fn add_executes_and_coerces_numeric_strings() {
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Add,
                Constant::Number(2.5),
                Constant::Number(4.0)
            )),
            6.5
        );
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Add,
                Constant::String(b" 12 ".to_vec()),
                Constant::String(b"0x10".to_vec())
            )),
            28.0
        );
    }

    #[test]
    fn sub_executes() {
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Sub,
                Constant::Number(5.0),
                Constant::Number(7.0)
            )),
            -2.0
        );
    }

    #[test]
    fn mul_executes_and_preserves_negative_zero() {
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Mul,
                Constant::Number(-3.0),
                Constant::Number(4.0)
            )),
            -12.0
        );
        let outcome =
            arithmetic_fixture(Opcode::Mul, Constant::Number(0.0), Constant::Number(-1.0));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        let value = match &snapshot.regs[2] {
            Value::Number(value) => *value,
            other => panic!("expected number, got {other:?}"),
        };
        assert_eq!(value.to_bits(), (-0.0f64).to_bits());
    }

    #[test]
    fn div_executes_with_infinities_and_nan() {
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Div,
                Constant::Number(1.0),
                Constant::Number(0.0)
            )),
            f64::INFINITY
        );
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Div,
                Constant::Number(-1.0),
                Constant::Number(0.0)
            )),
            f64::NEG_INFINITY
        );
        let outcome = arithmetic_fixture(Opcode::Div, Constant::Number(0.0), Constant::Number(0.0));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        match &snapshot.regs[2] {
            Value::Number(value) => assert!(value.is_nan()),
            other => panic!("expected NaN, got {other:?}"),
        }
    }

    #[test]
    fn mod_uses_lua_floor_semantics() {
        for (left, right, expected) in [
            (-7.0, 3.0, 2.0),
            (5.5, 2.0, 1.5),
            (-5.5, 2.0, 0.5),
            (7.0, -3.0, -2.0),
        ] {
            assert_eq!(
                arithmetic_result(&arithmetic_fixture(
                    Opcode::Mod,
                    Constant::Number(left),
                    Constant::Number(right)
                )),
                expected,
                "{left} % {right}"
            );
        }
    }

    #[test]
    fn pow_executes() {
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Pow,
                Constant::Number(2.0),
                Constant::Number(10.0)
            )),
            1024.0
        );
        assert_eq!(
            arithmetic_result(&arithmetic_fixture(
                Opcode::Pow,
                Constant::Number(9.0),
                Constant::Number(0.5)
            )),
            3.0
        );
    }

    #[test]
    fn concat_concatenates_strings_and_formats_numbers_like_lua() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![
                Constant::String(b"n=".to_vec()),
                Constant::Number(1.5),
                Constant::String(b"!".to_vec()),
                Constant::Number(1e14),
            ],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 3),
                inst(Opcode::Concat, 3, 0, 1),
                inst(Opcode::Concat, 4, 3, 2),
                return_none(),
            ],
            5,
        ));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[3], Value::from_text("n=1.5"));
        assert_eq!(snapshot.regs[4], Value::from_text("n=1.51e+014"));
    }

    #[test]
    fn eq_and_ne_handle_nan_negative_zero_and_metatype_rules() {
        let constants = vec![
            Constant::Number(f64::NAN),
            Constant::Number(0.0),
            Constant::Number(-0.0),
            Constant::String(b"a".to_vec()),
            Constant::Number(1.0),
        ];
        let outcome = execute_without_args(module_with_constant_code(
            constants,
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 2),
                inst_bx(Opcode::LoadK, 3, 3),
                inst_bx(Opcode::LoadK, 4, 4),
                inst(Opcode::Eq, 5, 1, 2),
                inst(Opcode::Eq, 6, 0, 0),
                inst(Opcode::Ne, 7, 0, 0),
                inst(Opcode::Eq, 8, 3, 4),
                inst(Opcode::Ne, 9, 3, 4),
                inst(Opcode::Eq, 10, 1, 4),
                return_none(),
            ],
            11,
        ));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[5], Value::Boolean(true));
        assert_eq!(snapshot.regs[6], Value::Boolean(false));
        assert_eq!(snapshot.regs[7], Value::Boolean(true));
        assert_eq!(snapshot.regs[8], Value::Boolean(false));
        assert_eq!(snapshot.regs[9], Value::Boolean(true));
        assert_eq!(snapshot.regs[10], Value::Boolean(false));
    }

    #[test]
    fn lt_and_le_compare_numbers_strings_and_nan() {
        let nan = f64::NAN;
        let constants = vec![
            Constant::Number(1.0),
            Constant::Number(2.0),
            Constant::Number(2.0),
            Constant::Number(nan),
            Constant::String(b"abc".to_vec()),
            Constant::String(b"abd".to_vec()),
        ];
        let outcome = execute_without_args(module_with_constant_code(
            constants,
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 2),
                inst_bx(Opcode::LoadK, 3, 3),
                inst_bx(Opcode::LoadK, 4, 4),
                inst_bx(Opcode::LoadK, 5, 5),
                inst(Opcode::Lt, 6, 0, 1),
                inst(Opcode::Le, 7, 1, 2),
                inst(Opcode::Lt, 8, 1, 0),
                inst(Opcode::Lt, 9, 3, 0),
                inst(Opcode::Le, 10, 0, 3),
                inst(Opcode::Lt, 11, 4, 5),
                inst(Opcode::Le, 12, 5, 4),
                return_none(),
            ],
            13,
        ));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[6], Value::Boolean(true));
        assert_eq!(snapshot.regs[7], Value::Boolean(true));
        assert_eq!(snapshot.regs[8], Value::Boolean(false));
        assert_eq!(snapshot.regs[9], Value::Boolean(false));
        assert_eq!(snapshot.regs[10], Value::Boolean(false));
        assert_eq!(snapshot.regs[11], Value::Boolean(true));
        assert_eq!(snapshot.regs[12], Value::Boolean(false));
    }

    #[test]
    fn unm_negates_numbers_and_coerces_numeric_strings() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![
                Constant::Number(2.5),
                Constant::String(b"7".to_vec()),
                Constant::Number(0.0),
            ],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 2),
                inst(Opcode::Unm, 3, 0, 0),
                inst(Opcode::Unm, 4, 1, 0),
                inst(Opcode::Unm, 5, 2, 0),
                return_none(),
            ],
            6,
        ));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[3], Value::Number(-2.5));
        assert_eq!(snapshot.regs[4], Value::Number(-7.0));
        match &snapshot.regs[5] {
            Value::Number(value) => assert_eq!(value.to_bits(), (-0.0f64).to_bits()),
            other => panic!("expected negative zero, got {other:?}"),
        }
    }

    #[test]
    fn not_tests_lua_truthiness() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![
                Constant::Nil,
                Constant::Boolean(false),
                Constant::Boolean(true),
                Constant::Number(0.0),
                Constant::String(Vec::new()),
            ],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 2),
                inst_bx(Opcode::LoadK, 3, 3),
                inst_bx(Opcode::LoadK, 4, 4),
                inst(Opcode::Not, 5, 0, 0),
                inst(Opcode::Not, 6, 1, 0),
                inst(Opcode::Not, 7, 2, 0),
                inst(Opcode::Not, 8, 3, 0),
                inst(Opcode::Not, 9, 4, 0),
                return_none(),
            ],
            10,
        ));
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[5], Value::Boolean(true));
        assert_eq!(snapshot.regs[6], Value::Boolean(true));
        assert_eq!(snapshot.regs[7], Value::Boolean(false));
        assert_eq!(snapshot.regs[8], Value::Boolean(false));
        assert_eq!(snapshot.regs[9], Value::Boolean(false));
    }

    #[test]
    fn len_returns_byte_length_of_strings_and_raw_sequence_border_of_tables() {
        let module = module_with_constant_code(
            vec![Constant::String(b"a\0b".to_vec())],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst(Opcode::Len, 2, 0, 0),
                return_none(),
            ],
            3,
        );
        let outcome = execute_without_args(module);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[2], Value::Number(3.0));

        let table_module = Module::new(
            Vec::new(),
            vec![Prototype {
                param_count: 1,
                is_vararg: false,
                max_registers: 2,
                upvalues: Vec::new(),
                code: vec![inst(Opcode::Len, 1, 0, 0), return_none()],
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        );
        let table = Table::new();
        table
            .borrow_mut()
            .raw_set(Value::Number(1.0), Value::Boolean(true))
            .unwrap();
        table
            .borrow_mut()
            .raw_set(Value::Number(2.0), Value::Boolean(true))
            .unwrap();
        table
            .borrow_mut()
            .raw_set(Value::Number(4.0), Value::Boolean(true))
            .unwrap();
        let outcome = execute(table_module, Table::new(), &[Value::Table(table)]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[1], Value::Number(2.0));
    }

    #[test]
    fn range_and_type_errors_are_structured_and_snapshot_state() {
        let module = module_with_constant_code(
            vec![Constant::Number(1.0)],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst(Opcode::Add, 1, 0, 2),
                return_none(),
            ],
            3,
        );
        let outcome = execute_without_args(module);
        let (error, snapshot) = expect_error(&outcome);
        assert_eq!(error.class(), "arithmetic");
        assert_eq!(
            error,
            &VmError::Arithmetic {
                operand_type: "nil"
            }
        );
        assert_eq!(
            error.to_string(),
            "attempt to perform arithmetic on a nil value"
        );
        assert_eq!(snapshot.pc, 1);
        assert_eq!(snapshot.regs[0], Value::Number(1.0));
        assert_eq!(snapshot.regs[1], Value::Nil);

        // A comparison type error is reported at the failing instruction.
        let compare_module = module_with_constant_code(
            vec![Constant::Boolean(true), Constant::Number(1.0)],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(Opcode::Lt, 2, 0, 1),
                return_none(),
            ],
            3,
        );
        let outcome = execute_without_args(compare_module);
        let (error, snapshot) = expect_error(&outcome);
        assert_eq!(error.class(), "compare");
        assert_eq!(
            error,
            &VmError::Compare {
                left: "boolean",
                right: "number"
            }
        );
        assert_eq!(snapshot.pc, 2);

        // Unsupported instructions cannot bypass the loader validation and
        // become executable errors: `CALL` is structurally valid but left for
        // milestone 4.5, so it stops before touching the frame.
        let loaded = LoadedModule::from_module(module_with_constant_code(
            Vec::new(),
            vec![inst(Opcode::Call, 0, 0, 0), return_none()],
            1,
        ))
        .unwrap();
        let interp = Interpreter::new(loaded);
        let env = Table::new();
        let function = FunctionRef::root(0, env.clone());
        let mut frame = Frame::new(0, 1, 0, false, function, &[]);
        frame.arm_open_range(0, 1).unwrap();
        let outcome = interp.run_frame(&mut frame);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Call, 0));
        // Unsupported dispatch happens before expiry, so an active open range
        // is still visible in the snapshot for debugging.
        assert!(snapshot.open_valid);
        assert!(Rc::ptr_eq(&snapshot.environment, &env));
    }

    #[test]
    fn unsupported_opcode_stops_before_execution_and_preserves_snapshot() {
        let module = Module::new(
            Vec::new(),
            vec![Prototype {
                param_count: 1,
                is_vararg: false,
                max_registers: 2,
                upvalues: Vec::new(),
                code: vec![inst(Opcode::Call, 0, 0, 0), return_none()],
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        );
        let env = Table::new();
        let outcome = execute(module, env.clone(), &[Value::Number(5.0)]);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!(opcode, Opcode::Call);
        assert_eq!(pc, 0);
        // Parameter initialisation happened; the unsupported instruction did not.
        assert_eq!(snapshot.regs[0], Value::Number(5.0));
        assert_eq!(snapshot.regs[1], Value::Nil);
        assert_eq!(snapshot.pc, 0);
        assert!(!snapshot.open_valid);

        for opcode in Opcode::ALL {
            let supported = matches!(
                opcode,
                Opcode::Move
                    | Opcode::LoadK
                    | Opcode::LoadNil
                    | Opcode::LoadBool
                    | Opcode::NewTable
                    | Opcode::GetTable
                    | Opcode::SetTable
                    | Opcode::GetGlobal
                    | Opcode::SetGlobal
                    | Opcode::Add
                    | Opcode::Sub
                    | Opcode::Mul
                    | Opcode::Div
                    | Opcode::Mod
                    | Opcode::Pow
                    | Opcode::Concat
                    | Opcode::Eq
                    | Opcode::Ne
                    | Opcode::Lt
                    | Opcode::Le
                    | Opcode::Unm
                    | Opcode::Not
                    | Opcode::Len
                    | Opcode::Jmp
                    | Opcode::JmpIf
                    | Opcode::JmpIfNot
                    | Opcode::Vararg
                    | Opcode::ForPrep
                    | Opcode::ForLoop
                    | Opcode::SetList
            );
            assert_eq!(is_supported_opcode(opcode), supported, "{opcode:?}");
        }
    }

    #[test]
    fn varargs_and_parameters_keep_explicit_counts_including_trailing_nil() {
        let module = Module::new(
            vec![Constant::Number(9.0)],
            vec![Prototype {
                param_count: 2,
                is_vararg: true,
                max_registers: 4,
                upvalues: Vec::new(),
                code: vec![inst(Opcode::Move, 2, 0, 0), return_none()],
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        );
        let outcome = execute(
            module,
            Table::new(),
            &[
                Value::Number(1.0),
                Value::Nil,
                Value::from_text("extra"),
                Value::Nil,
            ],
        );
        let (_, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!(pc, 1);
        assert_eq!(snapshot.regs[0], Value::Number(1.0));
        assert_eq!(snapshot.regs[1], Value::Nil);
        assert_eq!(snapshot.regs[2], Value::Number(1.0));
        assert_eq!(
            snapshot.varargs,
            Some(vec![Value::from_text("extra"), Value::Nil])
        );
        assert_eq!(snapshot.nvarargs, 2);
    }

    #[test]
    fn interpreter_expires_open_ranges_before_non_consumer_instructions() {
        let module = module_with_constant_code(
            vec![Constant::Number(3.0)],
            vec![inst_bx(Opcode::LoadK, 0, 0), return_none()],
            2,
        );
        let loaded = LoadedModule::from_module(module).unwrap();
        let interpreter = Interpreter::new(loaded);
        let env = Table::new();
        let function = FunctionRef::root(0, env);
        let mut frame = Frame::new(0, 2, 0, false, function, &[]);
        frame.arm_open_range(1, 2).unwrap();
        assert!(frame.open_valid());
        let outcome = interpreter.run_frame(&mut frame);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 1));
        assert_eq!(snapshot.regs[0], Value::Number(3.0));
        assert!(!snapshot.open_valid);
    }

    #[test]
    fn dynamic_environment_callback_observed_during_global_read_chain() {
        // A host-provided environment __index function returns a value; this
        // mirrors a callback changing observable global state while executing.
        let calls = Rc::new(RefCell::new(Vec::new()));
        let calls_writer = calls.clone();
        let env = Table::new();
        let env_mt = Table::new();
        env_mt
            .borrow_mut()
            .raw_set(
                Value::from_text("__index"),
                Value::Function(FunctionRef::host(move |args| {
                    let key = match &args[1] {
                        Value::String(bytes) => String::from_utf8_lossy(bytes).into_owned(),
                        other => format!("{other:?}"),
                    };
                    calls_writer.borrow_mut().push(key.clone());
                    Ok(vec![if key == "a" {
                        Value::Number(11.0)
                    } else {
                        Value::Number(22.0)
                    }])
                })),
            )
            .unwrap();
        env.borrow_mut().set_metatable(Some(env_mt));

        let module = module_with_constant_code(
            vec![
                Constant::String(b"a".to_vec()),
                Constant::String(b"b".to_vec()),
            ],
            vec![
                inst_bx(Opcode::GetGlobal, 0, 0),
                inst_bx(Opcode::GetGlobal, 1, 1),
                return_none(),
            ],
            2,
        );
        let outcome = execute(module, env, &[]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Number(11.0));
        assert_eq!(snapshot.regs[1], Value::Number(22.0));
        assert_eq!(*calls.borrow(), vec!["a".to_string(), "b".to_string()]);
    }

    #[test]
    fn newtable_gettable_and_settable_use_lua_host_indexing() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![
                Constant::Number(1.0),
                Constant::String(b"k".to_vec()),
                Constant::Number(41.0),
                Constant::String(b"missing".to_vec()),
            ],
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst_bx(Opcode::LoadK, 2, 2),
                inst(Opcode::SetTable, 0, 1, 2),
                inst(Opcode::GetTable, 3, 0, 1),
                inst_bx(Opcode::LoadK, 4, 1),
                inst(Opcode::SetTable, 0, 4, 2),
                inst(Opcode::GetTable, 5, 0, 4),
                inst_bx(Opcode::LoadK, 6, 3),
                inst(Opcode::GetTable, 7, 0, 6),
                return_none(),
            ],
            8,
        ));
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 10));
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(
            table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(41.0)
        );
        assert_eq!(
            table.borrow().raw_get(&Value::from_text("k")),
            Value::Number(41.0)
        );
        assert_eq!(snapshot.regs[3], Value::Number(41.0));
        assert_eq!(snapshot.regs[5], Value::Number(41.0));
        assert_eq!(snapshot.regs[7], Value::Nil);

        // Fresh NEWTABLE instructions produce distinct table identities.
        let two_tables = execute_without_args(module_with_constant_code(
            Vec::new(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst(Opcode::NewTable, 1, 0, 0),
                return_none(),
            ],
            2,
        ));
        let (_, _, snapshot) = expect_unsupported(&two_tables);
        let (Value::Table(first), Value::Table(second)) = (&snapshot.regs[0], &snapshot.regs[1])
        else {
            panic!("expected two tables");
        };
        assert!(!Rc::ptr_eq(first, second));
    }

    #[test]
    fn gettable_and_settable_honor_index_and_newindex_metamethods() {
        let env = Table::new();
        let proxy = Table::new();
        let writes = Rc::new(RefCell::new(Vec::<(Value, Value)>::new()));
        let writes_for_newindex = writes.clone();
        let metatable = Table::new();
        metatable
            .borrow_mut()
            .raw_set(
                Value::from_text("__index"),
                Value::Function(FunctionRef::host(|args| {
                    let key = args.get(1).cloned().unwrap_or(Value::Nil);
                    Ok(vec![if key == Value::from_text("a") {
                        Value::Number(11.0)
                    } else {
                        Value::Nil
                    }])
                })),
            )
            .unwrap();
        metatable
            .borrow_mut()
            .raw_set(
                Value::from_text("__newindex"),
                Value::Function(FunctionRef::host(move |args| {
                    writes_for_newindex.borrow_mut().push((
                        args.get(1).cloned().unwrap_or(Value::Nil),
                        args.get(2).cloned().unwrap_or(Value::Nil),
                    ));
                    Ok(Vec::new())
                })),
            )
            .unwrap();
        proxy.borrow_mut().set_metatable(Some(metatable));
        env.borrow_mut()
            .raw_set(Value::from_text("proxy"), Value::Table(proxy.clone()))
            .unwrap();

        let module = module_with_constant_code(
            vec![
                Constant::String(b"proxy".to_vec()),
                Constant::String(b"a".to_vec()),
                Constant::Number(5.0),
                Constant::String(b"missing".to_vec()),
            ],
            vec![
                inst_bx(Opcode::GetGlobal, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(Opcode::GetTable, 2, 0, 1),
                inst_bx(Opcode::LoadK, 3, 2),
                inst(Opcode::SetTable, 0, 1, 3),
                inst_bx(Opcode::LoadK, 4, 3),
                inst(Opcode::GetTable, 5, 0, 4),
                return_none(),
            ],
            6,
        );
        let outcome = execute(module, env, &[]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[2], Value::Number(11.0));
        assert_eq!(snapshot.regs[5], Value::Nil);
        assert_eq!(
            *writes.borrow(),
            vec![(Value::from_text("a"), Value::Number(5.0))]
        );
        // The __newindex callback does not raw-set the proxy.
        assert_eq!(proxy.borrow().raw_len(), 0);
    }

    #[test]
    fn gettable_and_settable_reject_non_table_operands() {
        let get = execute_without_args(module_with_constant_code(
            vec![Constant::Number(1.0), Constant::String(b"k".to_vec())],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(Opcode::GetTable, 2, 0, 1),
                return_none(),
            ],
            3,
        ));
        let (error, snapshot) = expect_error(&get);
        assert_eq!(error.class(), "index");
        assert_eq!(snapshot.pc, 2);
        assert_eq!(snapshot.regs[2], Value::Nil);

        let set = execute_without_args(module_with_constant_code(
            vec![Constant::Number(1.0), Constant::String(b"k".to_vec())],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(Opcode::SetTable, 0, 1, 0),
                return_none(),
            ],
            2,
        ));
        let (error, snapshot) = expect_error(&set);
        assert_eq!(error.class(), "index");
        assert_eq!(snapshot.pc, 2);
    }

    #[test]
    fn jumps_conditional_jumps_truthiness_and_range_expiry() {
        let outcome = execute_without_args(module_with_constant_code(
            vec![
                Constant::Boolean(false),
                Constant::Number(10.0),
                Constant::Boolean(true),
                Constant::Number(99.0),
                Constant::Number(0.0),
                Constant::String(Vec::new()),
            ],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),     // false
                inst_sbx(Opcode::JmpIf, 0, 1),    // not taken
                inst_bx(Opcode::LoadK, 1, 1),     // R1 = 10
                inst_sbx(Opcode::JmpIfNot, 0, 1), // taken -> pc5
                inst_bx(Opcode::LoadK, 1, 3),     // skipped
                inst_bx(Opcode::LoadK, 2, 2),     // true
                inst_sbx(Opcode::JmpIf, 2, 1),    // taken -> pc8
                inst_bx(Opcode::LoadK, 3, 3),     // skipped
                inst_bx(Opcode::LoadK, 3, 4),     // 0 (truthy)
                inst_sbx(Opcode::JmpIfNot, 3, 1), // not taken
                inst_bx(Opcode::LoadK, 4, 1),     // R4 = 10
                inst_bx(Opcode::LoadK, 5, 5),     // "" (truthy)
                inst_sbx(Opcode::JmpIf, 5, 1),    // taken -> pc14
                inst_bx(Opcode::LoadK, 4, 3),     // skipped
                return_none(),
            ],
            6,
        ));
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 14));
        assert_eq!(snapshot.regs[1], Value::Number(10.0));
        assert_eq!(snapshot.regs[2], Value::Boolean(true));
        assert_eq!(snapshot.regs[3], Value::Number(0.0));
        assert_eq!(snapshot.regs[4], Value::Number(10.0));
        assert_eq!(snapshot.regs[5], Value::string(Vec::new()));

        // Unconditional JMP target and expiry.
        let jump_module = module_with_constant_code(
            vec![Constant::Number(99.0), Constant::Number(7.0)],
            vec![
                inst_sbx(Opcode::Jmp, 0, 1),
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 0, 1),
                return_none(),
            ],
            2,
        );
        let loaded = LoadedModule::from_module(jump_module).unwrap();
        let interp = Interpreter::new(loaded);
        let env = Table::new();
        let function = FunctionRef::root(0, env);
        let mut frame = Frame::new(0, 2, 0, false, function, &[]);
        frame.arm_open_range(1, 2).unwrap();
        let outcome = interp.run_frame(&mut frame);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 3));
        assert_eq!(snapshot.regs[0], Value::Number(7.0));
        assert!(!snapshot.open_valid);

        // Both JmpIf paths expire an active range before branching.
        let conditional = module_with_constant_code(
            vec![Constant::Number(7.0)],
            vec![
                inst_sbx(Opcode::JmpIf, 0, 1),
                inst_bx(Opcode::LoadK, 1, 0),
                return_none(),
            ],
            2,
        );
        let loaded = LoadedModule::from_module(conditional).unwrap();
        let interp = Interpreter::new(loaded);
        for (taken, expected_r1) in [(false, Value::Number(7.0)), (true, Value::Nil)] {
            let function = FunctionRef::root(0, Table::new());
            let mut frame = Frame::new(0, 2, 0, false, function, &[]);
            frame.write_reg(0, Value::Boolean(taken)).unwrap();
            frame.arm_open_range(1, 2).unwrap();
            let outcome = interp.run_frame(&mut frame);
            let (opcode, pc, snapshot) = expect_unsupported(&outcome);
            assert_eq!((opcode, pc), (Opcode::Return, 2));
            assert_eq!(snapshot.regs[1], expected_r1);
            assert!(!snapshot.open_valid);
        }
    }

    fn numeric_for_outcome(init: Constant, limit: Constant, step: Constant) -> RunOutcome {
        execute_without_args(module_with_constant_code(
            vec![init, limit, step, Constant::Number(0.0)],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst_bx(Opcode::LoadK, 2, 2),
                inst_bx(Opcode::LoadK, 3, 3),
                inst_sbx(Opcode::ForPrep, 0, 2), // exit = RETURN at pc7
                inst(Opcode::Add, 3, 3, 0),
                inst_sbx(Opcode::ForLoop, 0, -2), // body = pc5
                return_none(),
            ],
            4,
        ))
    }

    #[test]
    fn numeric_for_covers_conversion_step_sign_nan_infinity_and_zero() {
        let cases: &[(f64, f64, f64, f64, f64)] = &[
            (1.0, 3.0, 1.0, 6.0, 4.0),
            (3.0, 1.0, -1.0, 6.0, 0.0),
            (5.0, 1.0, 1.0, 0.0, 5.0),
            (1.0, 3.0, 0.0, 0.0, 1.0),
            (1.0, 3.0, f64::NAN, 0.0, 1.0),
            (1.0, 1.0, f64::INFINITY, 1.0, f64::INFINITY),
            (1.0, 3.0, f64::NEG_INFINITY, 0.0, 1.0),
            (0.1, 0.3, 0.1, 0.30000000000000004, 0.30000000000000004),
        ];
        for &(init, limit, step, sum, final_index) in cases {
            let outcome = numeric_for_outcome(
                Constant::Number(init),
                Constant::Number(limit),
                Constant::Number(step),
            );
            let (opcode, pc, snapshot) = expect_unsupported(&outcome);
            assert_eq!((opcode, pc), (Opcode::Return, 7));
            assert_eq!(
                snapshot.regs[3],
                Value::Number(sum),
                "sum for ({init}, {limit}, {step})"
            );
            match &snapshot.regs[0] {
                Value::Number(value) if final_index.is_nan() => assert!(value.is_nan()),
                Value::Number(value) => assert_eq!(
                    *value, final_index,
                    "final index for ({init}, {limit}, {step})"
                ),
                other => panic!("expected numeric index, got {other:?}"),
            }
        }

        // Numeric strings are converted and rewritten in place.
        let strings = numeric_for_outcome(
            Constant::String(b" 1 ".to_vec()),
            Constant::String(b"3".to_vec()),
            Constant::String(b"0x1".to_vec()),
        );
        let (opcode, pc, snapshot) = expect_unsupported(&strings);
        assert_eq!((opcode, pc), (Opcode::Return, 7));
        assert_eq!(snapshot.regs[0], Value::Number(4.0));
        assert_eq!(snapshot.regs[1], Value::Number(3.0));
        assert_eq!(snapshot.regs[2], Value::Number(1.0));
        assert_eq!(snapshot.regs[3], Value::Number(6.0));

        // Negative zero survives numeric-string conversion and the zero-step
        // path keeps the converted value observable.
        let negative_zero = numeric_for_outcome(
            Constant::String(b" -0 ".to_vec()),
            Constant::String(b"-1".to_vec()),
            Constant::String(b"1".to_vec()),
        );
        let (opcode, pc, snapshot) = expect_unsupported(&negative_zero);
        assert_eq!((opcode, pc), (Opcode::Return, 7));
        match snapshot.regs[0] {
            Value::Number(value) => {
                assert_eq!(value, 0.0);
                assert!(value.is_sign_negative());
            }
            ref other => panic!("expected negative zero index, got {other:?}"),
        }
        assert_eq!(snapshot.regs[1], Value::Number(-1.0));
        assert_eq!(snapshot.regs[2], Value::Number(1.0));
        assert_eq!(snapshot.regs[3], Value::Number(0.0));
    }

    #[test]
    fn numeric_for_reports_host_compatible_conversion_errors_in_field_order() {
        let initial =
            numeric_for_outcome(Constant::Nil, Constant::Number(3.0), Constant::Number(1.0));
        let (error, snapshot) = expect_error(&initial);
        assert_eq!(
            error,
            &VmError::ForNumber {
                which: "initial value"
            }
        );
        assert_eq!(error.to_string(), "'for' initial value must be a number");
        assert_eq!(snapshot.pc, 4);
        assert_eq!(snapshot.regs[0], Value::Nil);

        let limit_bad = numeric_for_outcome(
            Constant::String(b"1".to_vec()),
            Constant::String(b"bad".to_vec()),
            Constant::Number(1.0),
        );
        let (error, snapshot) = expect_error(&limit_bad);
        assert_eq!(error, &VmError::ForNumber { which: "limit" });
        assert_eq!(snapshot.pc, 4);
        assert_eq!(snapshot.regs[0], Value::Number(1.0));
        assert_eq!(snapshot.regs[1], Value::string(b"bad".to_vec()));

        let step_bad = numeric_for_outcome(
            Constant::Number(1.0),
            Constant::Number(3.0),
            Constant::Boolean(true),
        );
        let (error, snapshot) = expect_error(&step_bad);
        assert_eq!(error, &VmError::ForNumber { which: "step" });
        assert_eq!(snapshot.pc, 4);
        assert_eq!(snapshot.regs[0], Value::Number(1.0));
        assert_eq!(snapshot.regs[1], Value::Number(3.0));
        assert_eq!(snapshot.regs[2], Value::Boolean(true));
    }

    #[test]
    fn vararg_is_a_pure_producer_with_exact_counts_and_spill() {
        let all = vararg_module(
            Vec::new(),
            vec![inst(Opcode::Vararg, 1, 0, 0), return_none()],
            2,
        );
        let args = vec![
            Value::Number(1.0),
            Value::Nil,
            Value::from_text("x"),
            Value::Number(4.0),
        ];
        let outcome = execute(all, Table::new(), &args);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 1));
        assert_eq!(snapshot.regs[1], Value::Number(1.0));
        assert_eq!(
            snapshot.spill,
            vec![Value::Nil, Value::from_text("x"), Value::Number(4.0)]
        );
        assert_eq!(snapshot.open_base, 1);
        assert_eq!(snapshot.top, 5);
        assert_eq!(snapshot.nvarargs, 4);
        assert_eq!(snapshot.varargs, Some(args));
        assert!(snapshot.open_valid);

        // B == 1 arms an active empty range at A, distinct from no range.
        let empty = vararg_module(
            Vec::new(),
            vec![inst(Opcode::Vararg, 0, 1, 0), return_none()],
            1,
        );
        let outcome = execute(empty, Table::new(), &[Value::Number(9.0)]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert!(snapshot.open_valid);
        assert_eq!(snapshot.open_base, 0);
        assert_eq!(snapshot.top, 0);
        assert_eq!(snapshot.regs[0], Value::Nil);

        // B >= 2 pads or truncates to exactly B-1 values.
        let padded = vararg_module(
            Vec::new(),
            vec![inst(Opcode::Vararg, 0, 4, 0), return_none()],
            3,
        );
        let outcome = execute(
            padded,
            Table::new(),
            &[Value::Number(10.0), Value::Number(20.0)],
        );
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Number(10.0));
        assert_eq!(snapshot.regs[1], Value::Number(20.0));
        assert_eq!(snapshot.regs[2], Value::Nil);
        assert_eq!(snapshot.top, 3);
        assert!(snapshot.open_valid);

        let truncated = vararg_module(
            Vec::new(),
            vec![inst(Opcode::Vararg, 0, 3, 0), return_none()],
            2,
        );
        let outcome = execute(
            truncated.clone(),
            Table::new(),
            &[
                Value::Number(10.0),
                Value::Number(20.0),
                Value::Number(30.0),
            ],
        );
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.regs[0], Value::Number(10.0));
        assert_eq!(snapshot.regs[1], Value::Number(20.0));
        assert_eq!(snapshot.top, 2);

        // A VARARG producer replaces and expires any prior active range.
        let loaded = LoadedModule::from_module(truncated).unwrap();
        let interp = Interpreter::new(loaded);
        let function = FunctionRef::root(0, Table::new());
        let mut frame = Frame::new(0, 2, 0, true, function, &[Value::Number(7.0)]);
        frame.arm_open_range(0, 9).unwrap();
        let outcome = interp.run_frame(&mut frame);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(snapshot.open_base, 0);
        assert_eq!(snapshot.top, 2);
        assert!(snapshot.open_valid);
    }

    #[test]
    fn vararg_range_expires_before_non_consumer_instructions_and_second_producers() {
        let expect_expired = |module: Module, args: &[Value], pc: usize| -> FrameSnapshot {
            let outcome = execute(module, Table::new(), args);
            let (error, snapshot) = expect_error(&outcome);
            assert_eq!(error, &VmError::OpenRangeNoActive { pc });
            assert_eq!(
                error.to_string(),
                "artex vm: invalid bytecode: no active open range"
            );
            assert!(!snapshot.open_valid);
            snapshot.clone()
        };
        let one = vec![Constant::Number(1.0)];
        let args = [
            Value::Number(7.0),
            Value::Nil,
            Value::from_text("x"),
            Value::Number(8.0),
        ];

        // Negative static write: LOADK overwrites a source register after
        // expiring the range.
        let static_write = vararg_module(
            one.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst_bx(Opcode::LoadK, 2, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        );
        let snapshot = expect_expired(static_write, &args, 4);
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);
        assert_eq!(snapshot.regs[2], Value::Number(1.0));
        assert_eq!(
            snapshot.spill,
            vec![Value::Nil, Value::from_text("x"), Value::Number(8.0)]
        );

        // Negative spill write: a second 300-value VARARG at the next base
        // overwrites the first range's spill addresses; an intervening write
        // then expires the second range, so SETLIST at the old base is
        // rejected without observing either range.
        let mut large_args: Vec<Value> = args.to_vec();
        for index in 5..=300 {
            large_args.push(Value::Number(index as f64));
        }
        let spill_write = vararg_module(
            one.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::Vararg, 3, 0, 0),
                inst_bx(Opcode::LoadK, 2, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            4,
        );
        let snapshot = expect_expired(spill_write, &large_args, 5);
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);
        assert_eq!(snapshot.regs[2], Value::Number(1.0));
        assert_eq!(snapshot.regs[3], Value::Number(7.0));
        assert_eq!(snapshot.spill[0], Value::Nil);
        assert_eq!(snapshot.spill[1], Value::from_text("x"));
        assert_eq!(snapshot.spill[2], Value::Number(8.0));

        // Positive: when the second producer is immediately followed by its
        // own consumer at the new base, only its values/count are observed.
        let second_producer = vararg_module(
            one.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::Vararg, 3, 0, 0),
                inst(Opcode::SetList, 0, 3, 1),
                return_none(),
            ],
            4,
        );
        let outcome = execute(second_producer, Table::new(), &large_args);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 5));
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        let borrowed = table.borrow();
        for (offset, expected) in large_args.iter().enumerate() {
            assert_eq!(
                borrowed.raw_get(&Value::Number((offset + 1) as f64)),
                *expected,
                "table key {}",
                offset + 1
            );
        }
        assert_eq!(borrowed.raw_len(), 299);
        assert_eq!(snapshot.top, 3);
        assert!(!snapshot.open_valid);
        assert!(snapshot.spill.iter().all(|value| *value == Value::Nil));

        // Negative unrelated instruction: NEWTABLE between producer and
        // SETLIST.
        let unrelated = vararg_module(
            one.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::NewTable, 4, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            5,
        );
        let snapshot = expect_expired(unrelated, &args, 4);
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);
        assert_eq!(snapshot.regs[4].type_name(), "table");

        // Negative unconditional JMP, even with an offset of zero.
        let jmp = vararg_module(
            one.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst_sbx(Opcode::Jmp, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        );
        let snapshot = expect_expired(jmp, &args, 4);
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);

        // Negative JMPIF/JMPIFNOT in both taken and fallthrough forms.
        // Condition lives in R2 and skipped/post LOADK in R7 so VARARG R3..
        // (4 args -> R3..=R6) never overwrites either register.
        for (opcode, taken_b, fallthrough_b) in
            [(Opcode::JmpIf, 1u8, 0u8), (Opcode::JmpIfNot, 0u8, 1u8)]
        {
            let taken = vararg_module(
                one.clone(),
                vec![
                    inst(Opcode::NewTable, 0, 0, 0),
                    inst_bx(Opcode::LoadK, 1, 0),
                    inst(Opcode::LoadBool, 2, taken_b, 0),
                    inst(Opcode::Vararg, 3, 0, 0),
                    inst_sbx(opcode, 2, 1),
                    inst_bx(Opcode::LoadK, 7, 0),
                    inst(Opcode::SetList, 0, 3, 1),
                    return_none(),
                ],
                8,
            );
            let snapshot = expect_expired(taken, &args, 6);
            let Value::Table(table) = &snapshot.regs[0] else {
                panic!("expected table in R0");
            };
            assert_eq!(table.borrow().raw_len(), 0);
            assert_eq!(snapshot.regs[7], Value::Nil);

            let fallthrough = vararg_module(
                one.clone(),
                vec![
                    inst(Opcode::NewTable, 0, 0, 0),
                    inst_bx(Opcode::LoadK, 1, 0),
                    inst(Opcode::LoadBool, 2, fallthrough_b, 0),
                    inst(Opcode::Vararg, 3, 0, 0),
                    inst_sbx(opcode, 2, 1),
                    inst(Opcode::SetList, 0, 3, 1),
                    inst_bx(Opcode::LoadK, 7, 0),
                    return_none(),
                ],
                8,
            );
            let snapshot = expect_expired(fallthrough, &args, 5);
            let Value::Table(table) = &snapshot.regs[0] else {
                panic!("expected table in R0");
            };
            assert_eq!(table.borrow().raw_len(), 0);
            assert_eq!(snapshot.regs[7], Value::Nil);
        }

        // Negative LOADBOOL C=1 skip landing on SETLIST.
        let skip = vararg_module(
            one.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 3, 0, 0),
                inst(Opcode::LoadBool, 2, 1, 1),
                inst_bx(Opcode::LoadK, 7, 0),
                inst(Opcode::SetList, 0, 3, 1),
                return_none(),
            ],
            8,
        );
        let snapshot = expect_expired(skip, &args, 5);
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);
        assert_eq!(snapshot.regs[7], Value::Nil);

        // Negative FORPREP jump target landing on SETLIST.
        let forprep = vararg_module(
            vec![Constant::Number(1.0), Constant::Number(5.0)],
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst_bx(Opcode::LoadK, 2, 1),
                inst_bx(Opcode::LoadK, 3, 0),
                inst_bx(Opcode::LoadK, 4, 0),
                inst(Opcode::Vararg, 5, 0, 0),
                inst_sbx(Opcode::ForPrep, 2, 2),
                inst(Opcode::Add, 5, 5, 5),
                inst_sbx(Opcode::ForLoop, 2, -2),
                inst(Opcode::SetList, 0, 5, 1),
                return_none(),
            ],
            6,
        );
        let snapshot = expect_expired(forprep, &args, 9);
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);

        // Negative FORLOOP fallthrough landing on SETLIST.
        let forloop = vararg_module(
            one,
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst_bx(Opcode::LoadK, 2, 0),
                inst_bx(Opcode::LoadK, 3, 0),
                inst_bx(Opcode::LoadK, 4, 0),
                inst_sbx(Opcode::ForPrep, 2, 2),
                inst(Opcode::Vararg, 5, 0, 0),
                inst_sbx(Opcode::ForLoop, 2, -2),
                inst(Opcode::SetList, 0, 5, 1),
                return_none(),
            ],
            6,
        );
        let outcome = execute(forloop, Table::new(), &[Value::Number(9.0)]);
        let (error, snapshot) = expect_error(&outcome);
        assert_eq!(error, &VmError::OpenRangeNoActive { pc: 8 });
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table in R0");
        };
        assert_eq!(table.borrow().raw_len(), 0);
        assert_eq!(snapshot.regs[2], Value::Number(2.0));
        assert_eq!(snapshot.regs[5], Value::Number(9.0));
    }

    fn setlist_fixture() -> Module {
        vararg_module(
            vec![Constant::Number(1.0)],
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0), // starting key = 1
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        )
    }

    #[test]
    fn setlist_expands_all_values_clears_static_and_spill_and_closes_range() {
        let args = vec![
            Value::Number(10.0),
            Value::Nil,
            Value::from_text("x"),
            Value::Number(40.0),
        ];
        let outcome = execute(setlist_fixture(), Table::new(), &args);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 4));
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(
            table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(10.0)
        );
        assert_eq!(table.borrow().raw_get(&Value::Number(2.0)), Value::Nil);
        assert_eq!(
            table.borrow().raw_get(&Value::Number(3.0)),
            Value::from_text("x")
        );
        assert_eq!(
            table.borrow().raw_get(&Value::Number(4.0)),
            Value::Number(40.0)
        );
        assert_eq!(snapshot.regs[1], Value::Number(1.0));
        assert_eq!(snapshot.regs[2], Value::Nil);
        assert_eq!(snapshot.spill, vec![Value::Nil, Value::Nil, Value::Nil]);
        assert_eq!(snapshot.top, 2);
        assert!(!snapshot.open_valid);
        assert_eq!(snapshot.regs[0].type_name(), "table");
    }

    #[test]
    fn setlist_distinguishes_zero_values_from_one_nil_and_removes_existing_key() {
        // Existing table field 1 = 10, then source range at base 2/key 1.
        let module = vararg_module(
            vec![Constant::Number(1.0), Constant::Number(10.0)],
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst_bx(Opcode::LoadK, 3, 1),
                inst(Opcode::SetTable, 0, 1, 3),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            4,
        );
        let zero = execute(module.clone(), Table::new(), &[]);
        let (_, _, zero_snapshot) = expect_unsupported(&zero);
        let Value::Table(zero_table) = &zero_snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(
            zero_table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(10.0)
        );
        assert_eq!(zero_snapshot.top, 2);
        assert!(!zero_snapshot.open_valid);

        let one_nil = execute(module, Table::new(), &[Value::Nil]);
        let (_, _, nil_snapshot) = expect_unsupported(&one_nil);
        let Value::Table(nil_table) = &nil_snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(nil_table.borrow().raw_get(&Value::Number(1.0)), Value::Nil);
        assert_eq!(nil_table.borrow().raw_len(), 0);
        assert_eq!(nil_snapshot.top, 2);
        assert!(!nil_snapshot.open_valid);
    }

    #[test]
    fn setlist_supports_large_spill_expansions_without_a_255_value_cap() {
        let args: Vec<Value> = (1..=300)
            .map(|index| {
                if index == 5 || index == 150 || index == 300 {
                    Value::Nil
                } else {
                    Value::Number(index as f64)
                }
            })
            .collect();
        let outcome = execute(setlist_fixture(), Table::new(), &args);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 4));
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table");
        };
        let borrowed = table.borrow();
        for index in 1..=300 {
            let expected = if index == 5 || index == 150 || index == 300 {
                Value::Nil
            } else {
                Value::Number(index as f64)
            };
            assert_eq!(
                borrowed.raw_get(&Value::Number(index as f64)),
                expected,
                "table key {index}"
            );
        }
        assert_eq!(borrowed.raw_len(), 297);
        assert_eq!(snapshot.spill.len(), 299);
        assert!(snapshot.spill.iter().all(|value| *value == Value::Nil));
        assert_eq!(snapshot.regs[2], Value::Nil);
        assert_eq!(snapshot.top, 2);
        assert!(!snapshot.open_valid);
    }

    #[test]
    fn setlist_accepts_exact_base_and_rejects_mismatch_before_mutation() {
        let constants = vec![Constant::Number(1.0)];
        let mismatch = vararg_module(
            constants.clone(),
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 3, 0, 0),  // base 3
                inst(Opcode::SetList, 0, 2, 1), // expects base 2
                return_none(),
            ],
            4,
        );
        let outcome = execute(
            mismatch,
            Table::new(),
            &[Value::Number(5.0), Value::Number(6.0)],
        );
        let (error, snapshot) = expect_error(&outcome);
        assert_eq!(
            error,
            &VmError::OpenRangeBaseMismatch {
                expected: 2,
                found: 3,
                pc: 3
            }
        );
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(table.borrow().raw_len(), 0);
        assert_eq!(snapshot.regs[3], Value::Number(5.0));
        assert_eq!(snapshot.spill, vec![Value::Number(6.0)]);
        assert!(snapshot.open_valid);
        assert_eq!(snapshot.open_base, 3);
        assert_eq!(snapshot.top, 5);

        let accept = vararg_module(
            constants,
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 3, 0, 0), // base 3 matches B
                inst(Opcode::SetList, 0, 3, 1),
                return_none(),
            ],
            4,
        );
        let outcome = execute(
            accept,
            Table::new(),
            &[Value::Number(5.0), Value::Number(6.0)],
        );
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 4));
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(
            table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(5.0)
        );
        assert_eq!(
            table.borrow().raw_get(&Value::Number(2.0)),
            Value::Number(6.0)
        );
        assert_eq!(snapshot.regs[3], Value::Nil);
        assert_eq!(snapshot.spill, vec![Value::Nil]);
        assert_eq!(snapshot.top, 3);
        assert!(!snapshot.open_valid);
    }

    #[test]
    fn setlist_consumption_forbids_reuse_and_allows_a_fresh_producer() {
        let no_reuse = vararg_module(
            vec![Constant::Number(1.0)],
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        );
        let outcome = execute(
            no_reuse,
            Table::new(),
            &[Value::Number(7.0), Value::Number(8.0)],
        );
        let (error, snapshot) = expect_error(&outcome);
        assert_eq!(error, &VmError::OpenRangeNoActive { pc: 4 });
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(
            table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(7.0)
        );
        assert_eq!(
            table.borrow().raw_get(&Value::Number(2.0)),
            Value::Number(8.0)
        );
        assert_eq!(snapshot.regs[2], Value::Nil);
        assert_eq!(snapshot.spill, vec![Value::Nil]);
        assert_eq!(snapshot.top, 2);
        assert!(!snapshot.open_valid);

        // Change the starting key, then a fresh VARARG producer at the same
        // base feeds a second SETLIST after the first closed the range.
        let fresh = vararg_module(
            vec![Constant::Number(1.0), Constant::Number(5.0)],
            vec![
                inst(Opcode::NewTable, 0, 0, 0),
                inst_bx(Opcode::LoadK, 1, 0),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                inst_bx(Opcode::LoadK, 1, 1),  // key = 5
                inst(Opcode::Vararg, 2, 2, 0), // fresh range: one value (first vararg)
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        );
        let outcome = execute(
            fresh,
            Table::new(),
            &[Value::Number(7.0), Value::Number(8.0)],
        );
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!((opcode, pc), (Opcode::Return, 7));
        let Value::Table(table) = &snapshot.regs[0] else {
            panic!("expected table");
        };
        assert_eq!(
            table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(7.0)
        );
        assert_eq!(
            table.borrow().raw_get(&Value::Number(2.0)),
            Value::Number(8.0)
        );
        assert_eq!(
            table.borrow().raw_get(&Value::Number(5.0)),
            Value::Number(7.0)
        );
        assert_eq!(snapshot.top, 2);
        assert!(!snapshot.open_valid);
    }

    #[test]
    fn setlist_guard_order_is_placement_then_range_then_key_before_mutation() {
        let module = module_with_constant_code(Vec::new(), vec![return_none()], 4);
        let loaded = LoadedModule::from_module(module).unwrap();
        let interp = Interpreter::new(loaded);
        let table = Table::new();
        let function = FunctionRef::root(0, Table::new());
        let mut frame = Frame::new(0, 4, 0, false, function, &[]);
        frame.write_reg(0, Value::Table(table.clone())).unwrap();
        frame.write_reg(1, Value::from_text("not-a-key")).unwrap();
        frame.write_reg(2, Value::Number(9.0)).unwrap();
        frame.write_reg(3, Value::Number(8.0)).unwrap();
        frame.pc = 5;
        let assert_untouched = |frame: &Frame| {
            assert_eq!(frame.regs[0], Value::Table(table.clone()));
            assert_eq!(frame.regs[1], Value::from_text("not-a-key"));
            assert_eq!(frame.regs[2], Value::Number(9.0));
            assert_eq!(frame.regs[3], Value::Number(8.0));
            assert_eq!(table.borrow().raw_len(), 0);
        };

        // Placement precedes the no-active-range guard and all mutation.
        let error = interp.execute_setlist(&mut frame, 2, 2, 1).unwrap_err();
        assert_eq!(error, VmError::SetListOperands { a: 2, b: 2, c: 1 });
        assert_eq!(
            error.to_string(),
            "artex vm: invalid bytecode: SETLIST operands"
        );
        assert_untouched(&frame);

        // Active guard precedes key validation.
        let error = interp.execute_setlist(&mut frame, 0, 2, 1).unwrap_err();
        assert_eq!(error, VmError::OpenRangeNoActive { pc: 5 });
        assert_untouched(&frame);

        frame.arm_open_range(3, 1).unwrap();
        let error = interp.execute_setlist(&mut frame, 0, 2, 1).unwrap_err();
        assert_eq!(
            error,
            VmError::OpenRangeBaseMismatch {
                expected: 2,
                found: 3,
                pc: 5
            }
        );
        assert_untouched(&frame);

        frame.open_base = 2;
        frame.top = 1;
        frame.open_valid = true;
        let error = interp.execute_setlist(&mut frame, 0, 2, 1).unwrap_err();
        assert_eq!(
            error,
            VmError::OpenRangeUnderflow {
                open_base: 2,
                top: 1,
                pc: 5
            }
        );
        assert_untouched(&frame);

        // Valid active range and placement, but invalid key: no write/clear.
        frame.arm_open_range(2, 2).unwrap();
        let error = interp.execute_setlist(&mut frame, 0, 2, 1).unwrap_err();
        assert_eq!(error, VmError::SetListBase { pc: 5 });
        assert_eq!(
            error.to_string(),
            "artex vm: invalid bytecode: SETLIST base"
        );
        assert_untouched(&frame);
        assert!(frame.open_valid);
        assert_eq!(frame.top, 4);

        // Valid key consumes and clears both static/spill slots and closes.
        frame.write_reg(1, Value::Number(1.0)).unwrap();
        interp.execute_setlist(&mut frame, 0, 2, 1).unwrap();
        assert_eq!(
            table.borrow().raw_get(&Value::Number(1.0)),
            Value::Number(9.0)
        );
        assert_eq!(
            table.borrow().raw_get(&Value::Number(2.0)),
            Value::Number(8.0)
        );
        assert_eq!(frame.regs[2], Value::Nil);
        assert_eq!(frame.regs[3], Value::Nil);
        assert_eq!(frame.top, 2);
        assert!(!frame.open_valid);

        // Consumed range is not reusable.
        let error = interp.execute_setlist(&mut frame, 0, 2, 1).unwrap_err();
        assert_eq!(error, VmError::OpenRangeNoActive { pc: 5 });
        assert_eq!(table.borrow().raw_len(), 2);
        assert_eq!(frame.regs[2], Value::Nil);
        assert_eq!(frame.regs[3], Value::Nil);

        // An active empty range is accepted and consumed too.
        frame.arm_open_range(2, 0).unwrap();
        interp.execute_setlist(&mut frame, 0, 2, 1).unwrap();
        assert_eq!(frame.top, 2);
        assert!(!frame.open_valid);
        assert_eq!(table.borrow().raw_len(), 2);
    }

    #[test]
    fn setlist_rejects_every_invalid_starting_key_without_mutation() {
        let invalid_keys = [
            Constant::String(b"1".to_vec()),
            Constant::Nil,
            Constant::Boolean(true),
            Constant::Number(f64::NAN),
            Constant::Number(f64::INFINITY),
            Constant::Number(f64::NEG_INFINITY),
            Constant::Number(0.0),
            Constant::Number(-1.0),
            Constant::Number(1.5),
        ];
        for key in invalid_keys {
            let module = vararg_module(
                vec![key.clone()],
                vec![
                    inst(Opcode::NewTable, 0, 0, 0),
                    inst_bx(Opcode::LoadK, 1, 0),
                    inst(Opcode::Vararg, 2, 0, 0),
                    inst(Opcode::SetList, 0, 2, 1),
                    return_none(),
                ],
                3,
            );
            let outcome = execute(module, Table::new(), &[Value::Number(7.0)]);
            let (error, snapshot) = expect_error(&outcome);
            assert_eq!(
                error,
                &VmError::SetListBase { pc: 3 },
                "key constant {key:?}"
            );
            let Value::Table(table) = &snapshot.regs[0] else {
                panic!("expected table");
            };
            assert_eq!(table.borrow().raw_len(), 0);
            assert_eq!(snapshot.regs[2], Value::Number(7.0));
            assert!(snapshot.open_valid);
            assert_eq!(snapshot.open_base, 2);
            assert_eq!(snapshot.top, 3);
        }
    }

    #[test]
    fn setlist_rejects_non_table_destination_before_clearing_source() {
        let module = vararg_module(
            vec![Constant::Number(5.0), Constant::Number(1.0)],
            vec![
                inst_bx(Opcode::LoadK, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        );
        let outcome = execute(module, Table::new(), &[Value::Number(7.0)]);
        let (error, snapshot) = expect_error(&outcome);
        assert_eq!(error.class(), "index");
        assert_eq!(snapshot.pc, 3);
        assert_eq!(snapshot.regs[2], Value::Number(7.0));
        assert!(snapshot.open_valid);
        assert_eq!(snapshot.top, 3);
    }

    #[test]
    fn setlist_honors_newindex_metamethod_on_destination_table() {
        let env = Table::new();
        let proxy = Table::new();
        let writes = Rc::new(RefCell::new(Vec::<(Value, Value)>::new()));
        let writes_for_newindex = writes.clone();
        let metatable = Table::new();
        metatable
            .borrow_mut()
            .raw_set(
                Value::from_text("__newindex"),
                Value::Function(FunctionRef::host(move |args| {
                    writes_for_newindex.borrow_mut().push((
                        args.get(1).cloned().unwrap_or(Value::Nil),
                        args.get(2).cloned().unwrap_or(Value::Nil),
                    ));
                    Ok(Vec::new())
                })),
            )
            .unwrap();
        proxy.borrow_mut().set_metatable(Some(metatable));
        env.borrow_mut()
            .raw_set(Value::from_text("proxy"), Value::Table(proxy))
            .unwrap();

        let module = vararg_module(
            vec![Constant::String(b"proxy".to_vec()), Constant::Number(1.0)],
            vec![
                inst_bx(Opcode::GetGlobal, 0, 0),
                inst_bx(Opcode::LoadK, 1, 1),
                inst(Opcode::Vararg, 2, 0, 0),
                inst(Opcode::SetList, 0, 2, 1),
                return_none(),
            ],
            3,
        );
        let outcome = execute(module, env, &[Value::Number(5.0), Value::Number(6.0)]);
        let (_, _, snapshot) = expect_unsupported(&outcome);
        assert_eq!(
            *writes.borrow(),
            vec![
                (Value::Number(1.0), Value::Number(5.0)),
                (Value::Number(2.0), Value::Number(6.0)),
            ]
        );
        assert_eq!(snapshot.regs[2], Value::Nil);
        assert_eq!(snapshot.spill, vec![Value::Nil]);
        assert_eq!(snapshot.top, 2);
        assert!(!snapshot.open_valid);
    }
}
