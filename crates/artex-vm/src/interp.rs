//! Rust reference interpreter for milestone 4.3's supported instruction set.
//!
//! Dispatch fetches already-decoded `(opcode, A, B, C)` records, expires any
//! active open range before every supported non-consumer instruction, and
//! stops before the first structurally valid instruction outside 4.3's
//! execution subset (today every prototype ends in such a terminator, e.g.
//! `RETURN`).

use artex_bytecode::{Constant, Opcode};

use crate::error::VmError;
use crate::frame::{Frame, FrameSnapshot};
use crate::loader::{DecodedInstruction, LoadedModule, LoadedPrototype};
use crate::value::{
    arithmetic, concat, length, less_equal, less_than, logical_not, lua_equal, table_get,
    table_set, unary_minus, ArithmeticOp, FunctionRef, TableRef, Value,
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

/// Whether an opcode is executable in milestone 4.3.
pub fn is_supported_opcode(opcode: Opcode) -> bool {
    matches!(
        opcode,
        Opcode::Move
            | Opcode::LoadK
            | Opcode::LoadNil
            | Opcode::LoadBool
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

            // Every opcode executed in 4.3 is a non-consumer, non-producer:
            // an intervening instruction always invalidates an active range.
            frame.expire_open_range();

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
        // become executable errors: `NewTable` is structurally valid but left
        // for milestone 4.4, so it stops before touching the frame.
        let loaded = LoadedModule::from_module(module_with_constant_code(
            Vec::new(),
            vec![inst(Opcode::NewTable, 0, 0, 0), return_none()],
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
        assert_eq!((opcode, pc), (Opcode::NewTable, 0));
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
                code: vec![inst(Opcode::NewTable, 0, 0, 0), return_none()],
            }],
            vec![RootPrototype {
                proto_index: 0,
                capture_count: 0,
            }],
        );
        let env = Table::new();
        let outcome = execute(module, env.clone(), &[Value::Number(5.0)]);
        let (opcode, pc, snapshot) = expect_unsupported(&outcome);
        assert_eq!(opcode, Opcode::NewTable);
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
}
