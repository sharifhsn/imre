//! Experimental AOT backend for fixed integer programs. All inputs are checked
//! Imre nodes. Refuse unsupported operations before an object reaches the linker.
use crate::ir::{self, Builtin, Expr, ExprKind, Statement, Type};
use crate::ranges::RangeFacts;
use crate::tir::{Arithmetic, IntegerTir};
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, StackSlotData, StackSlotKind, UserFuncName, Value,
    condcodes::IntCC,
    types::{I8, I32, I64},
};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{DataDescription, FuncId, Linkage, Module, default_libcall_names};
use cranelift_object::{ObjectBuilder, ObjectModule};
use ruff_python_ast::{CmpOp, UnaryOp};
use std::collections::HashMap;
use std::fmt::Write;

pub(super) struct Target {
    optimize: bool,
    pub(super) result: Option<(Vec<u8>, String)>,
}

fn diagnostic(error: impl std::fmt::Display) -> String {
    format!("Cranelift: {error}")
}

impl Target {
    pub(super) fn new(optimize: bool) -> Self {
        Self {
            optimize,
            result: None,
        }
    }

    pub(super) fn emit(&mut self, module: &ir::Module) -> Result<(), String> {
        if !module.recursive_functions.is_empty()
            || !module.globals.is_empty()
            || module.command_flags.is_some()
        {
            return Err(diagnostic(
                "recursive calls, global storage and Python launchers are unsupported",
            ));
        }
        let mut flags = settings::builder();
        flags.set("is_pic", "true").map_err(diagnostic)?;
        flags
            .set("opt_level", if self.optimize { "speed" } else { "none" })
            .map_err(diagnostic)?;
        let isa = cranelift_native::builder_with_options(false)
            .map_err(diagnostic)?
            .finish(settings::Flags::new(flags))
            .map_err(diagnostic)?;
        let mut object = ObjectModule::new(
            ObjectBuilder::new(isa, "imre", default_libcall_names()).map_err(diagnostic)?,
        );
        let mut ids = Vec::new();
        let mut text = String::new();
        let functions = || module.functions.iter().chain([&module.entry]).enumerate();
        for (i, f) in functions() {
            let main = i == module.functions.len();
            if (!main && !matches!(f.returns, Type::Int | Type::None))
                || f.locals.iter().any(|ty| *ty != Type::Int)
            {
                return Err(diagnostic(format!(
                    "function {i} requires unsupported storage (locals {:?}, result {:?})",
                    f.locals, f.returns
                )));
            }
            let mut sig = object.make_signature();
            sig.params
                .extend(f.params.iter().map(|_| AbiParam::new(I64)));
            sig.returns.push(AbiParam::new(if main {
                I32
            } else if f.returns == Type::None {
                I8
            } else {
                I64
            }));
            let (name, linkage) = if main {
                ("main".to_owned(), Linkage::Export)
            } else {
                (format!("fn_{i}"), Linkage::Local)
            };
            ids.push(
                object
                    .declare_function(&name, linkage, &sig)
                    .map_err(diagnostic)?,
            );
        }
        let ranges = crate::ranges::analyze(module);
        for (i, f) in functions() {
            let main = i == module.functions.len();
            let id = ids[i];
            let mut ctx = object.make_context();
            let decl = object.declarations().get_function_decl(id);
            ctx.func.signature = decl.signature.clone();
            ctx.func.name = UserFuncName::user(0, id.as_u32());
            let mut fc = FunctionBuilderContext::new();
            let mut b = FunctionBuilder::new(&mut ctx.func, &mut fc);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let zero = b.ins().iconst(I64, 1);
            let locals = f
                .locals
                .iter()
                .map(|_| {
                    let v = b.declare_var(I64);
                    b.def_var(v, zero);
                    v
                })
                .collect::<Vec<_>>();
            // Calls transfer ownership of each argument to its parameter slot.
            for (pos, slot) in f.params.iter().enumerate() {
                let value = b.block_params(entry)[pos];
                b.def_var(locals[*slot], value);
            }
            let mut body = Body {
                b,
                object: &mut object,
                ids: &ids,
                imports: HashMap::new(),
                ranges: &ranges,
                locals,
                main,
                unit: f.returns == Type::None,
            };
            body.function(&f.body)
                .map_err(|e| diagnostic(format!("function {i}: {e}")))?;
            body.b.seal_all_blocks();
            body.b.finalize(body.object.target_config());
            ctx.verify(object.isa()).map_err(diagnostic)?;
            writeln!(
                text,
                "; {}\n{}",
                if main {
                    "main".into()
                } else {
                    format!("fn_{i}")
                },
                ctx.func.display()
            )
            .expect("writing to String");
            object.define_function(id, &mut ctx).map_err(diagnostic)?;
        }
        for (id, decl) in object.declarations().get_functions() {
            writeln!(text, "; u0:{} = {}", id.as_u32(), decl.linkage_name(id))
                .expect("writing to String");
        }
        self.result = Some((object.finish().emit().map_err(diagnostic)?, text));
        Ok(())
    }
}

struct Body<'a, 'ir> {
    b: FunctionBuilder<'a>,
    object: &'a mut ObjectModule,
    ids: &'a [FuncId],
    ranges: &'a RangeFacts<'ir>,
    locals: Vec<Variable>,
    main: bool,
    unit: bool,
    imports: HashMap<FuncId, cranelift_codegen::ir::FuncRef>,
}

impl Body<'_, '_> {
    fn call(&mut self, id: FuncId, args: &[Value]) -> Option<Value> {
        let func = *self
            .imports
            .entry(id)
            .or_insert_with(|| self.object.declare_func_in_func(id, self.b.func));
        let inst = self.b.ins().call(func, args);
        self.b.inst_results(inst).first().copied()
    }

    fn runtime(
        &mut self,
        name: &str,
        args: &[Value],
        result: Option<cranelift_codegen::ir::Type>,
    ) -> Result<Option<Value>, String> {
        let mut sig = self.object.make_signature();
        sig.params.extend(
            args.iter()
                .map(|&arg| AbiParam::new(self.b.func.dfg.value_type(arg))),
        );
        sig.returns.extend(result.map(AbiParam::new));
        let id = self
            .object
            .declare_function(name, Linkage::Import, &sig)
            .map_err(diagnostic)?;
        Ok(self.call(id, args))
    }

    fn word(
        &mut self,
        name: &str,
        args: &[Value],
        ty: cranelift_codegen::ir::Type,
    ) -> Result<Value, String> {
        Ok(self
            .runtime(name, args, Some(ty))?
            .expect("declared one return word"))
    }

    fn function(&mut self, stmts: &[Statement]) -> Result<(), String> {
        if self.main {
            let zero = self.b.ins().iconst(I32, 0);
            let null = self.b.ins().iconst(I64, 0);
            let auto = self.b.ins().iconst(I32, -1);
            self.runtime("imre_typed_start", &[zero, null], None)?;
            self.runtime("imre_native_config_init", &[zero, auto], None)?;
            self.runtime("imre_record_error_init", &[], None)?;
            self.runtime("imre_stdio_start", &[zero, auto, zero], None)?;
        }
        let result = match stmts.split_last() {
            Some((Statement::Return(expr), body)) => {
                self.suite(body)?;
                if self.main || self.unit {
                    if !matches!(expr.kind, ExprKind::None) {
                        return Err("expected a None return".into());
                    }
                    None
                } else {
                    Some(self.expr(expr)?)
                }
            }
            _ if self.main || self.unit => {
                self.suite(stmts)?;
                None
            }
            _ => return Err("expected a final integer return".into()),
        };
        self.cleanup()?;
        let result = match result {
            Some(v) => v,
            None if self.main => self.word("imre_finish_stdio", &[], I32)?,
            None => self.b.ins().iconst(I8, 0),
        };
        self.b.ins().return_(&[result]);
        Ok(())
    }

    fn cleanup(&mut self) -> Result<(), String> {
        for slot in 0..self.locals.len() {
            let v = self.b.use_var(self.locals[slot]);
            self.reference("imre_int_release", v)?;
        }
        Ok(())
    }

    // Only even words can own heap storage. Keep the common tagged path local.
    fn reference(&mut self, name: &str, v: Value) -> Result<(), String> {
        let heap = self.b.create_block();
        let done = self.b.create_block();
        let tag = self.b.ins().band_imm_s(v, 1);
        self.b.ins().brif(tag, done, &[], heap, &[]);
        self.b.switch_to_block(heap);
        self.runtime(name, &[v], None)?;
        self.b.ins().jump(done, &[]);
        self.b.switch_to_block(done);
        Ok(())
    }

    fn read(&mut self, slot: usize) -> Result<Value, String> {
        let v = self.b.use_var(self.locals[slot]);
        self.reference("imre_int_retain", v)?;
        Ok(v)
    }

    fn assign(&mut self, slot: usize, v: Value) -> Result<(), String> {
        let old = self.b.use_var(self.locals[slot]);
        self.reference("imre_int_release", old)?;
        self.b.def_var(self.locals[slot], v);
        Ok(())
    }

    fn clear(&mut self, slots: &[usize]) -> Result<(), String> {
        for &slot in slots {
            let zero = self.b.ins().iconst(I64, 1);
            self.assign(slot, zero)?;
        }
        Ok(())
    }

    fn check_error(&mut self, pending: Value) -> Result<(), String> {
        let error = self.b.create_block();
        let next = self.b.create_block();
        self.b.ins().brif(pending, error, &[], next, &[]);
        self.b.switch_to_block(error);
        self.b.set_cold_block(error);
        self.cleanup()?;
        let result = if self.main {
            // The native exit report has the same { i32, i1 } layout as LLVM main.
            let slot = self.b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                8,
                2,
            ));
            let report = self.b.ins().stack_addr(I64, slot, 0);
            self.runtime("imre_report_unhandled", &[report], None)?;
            self.word("imre_finish_unhandled", &[report], I32)?
        } else if self.unit {
            self.b.ins().iconst(I8, 0)
        } else {
            self.b.ins().iconst(I64, 1)
        };
        self.b.ins().return_(&[result]);
        self.b.switch_to_block(next);
        Ok(())
    }

    // Each expression produces one owned integer, including reads and calls.
    fn expr(&mut self, expr: &Expr) -> Result<Value, String> {
        if expr.ty != Type::Int {
            return Err(format!("expected int, got {:?}", expr.ty));
        }

        if let Some(n) = expr.tagged_integer_literal() {
            return Ok(self.b.ins().iconst(I64, (n << 1) | 1));
        }
        match &expr.kind {
            ExprKind::Int(s) => {
                let id = self
                    .object
                    .declare_anonymous_data(false, false)
                    .map_err(diagnostic)?;
                let mut data = DataDescription::new();
                data.define(s.as_bytes().into());
                self.object.define_data(id, &data).map_err(diagnostic)?;
                let global = self.object.declare_data_in_func(id, self.b.func);
                let ptr = self.b.ins().symbol_value(I64, global);
                let len = self
                    .b
                    .ins()
                    .iconst(I64, i64::try_from(s.len()).map_err(diagnostic)?);
                self.word("imre_int_literal", &[ptr, len], I64)
            }
            ExprKind::Local(slot) => self.read(*slot),
            ExprKind::Binary(op, a, b, origin) => {
                let (tir, facts) = IntegerTir::at(expr, self.ranges)
                    .ok_or_else(|| format!("unsupported binary operator {}", op.protocol()))?;
                let left = self.expr(a)?;
                let right = self.expr(b)?;
                let start = self.b.func.dfg.num_insts();
                let value = self.arithmetic(tir, left, right)?;
                crate::tir::emission(|| {
                    let dfg = &self.b.func.dfg;
                    let mut clif = String::new();
                    for index in start..dfg.num_insts() {
                        let id = cranelift_codegen::ir::Inst::from_u32(
                            u32::try_from(index).expect("CLIF instruction indices fit u32"),
                        );
                        writeln!(clif, "{}", dfg.display_inst(id)).expect("writing to String");
                    }
                    serde_json::json!({
                        "origin": origin, "facts":facts, "tir":tir, "function":self.b.func.name.to_string(),
                        "inputs":[left.to_string(),right.to_string()], "result":value.to_string(), "clif":clif,
                    })
                });
                self.reference("imre_int_release", left)?;
                self.reference("imre_int_release", right)?;
                Ok(value)
            }
            ExprKind::Unary(UnaryOp::USub, operand) => {
                let zero = self.b.ins().iconst(I64, 1);
                let v = self.expr(operand)?;
                let result = self.arithmetic(
                    IntegerTir::GuardedTagged {
                        op: Arithmetic::Subtract,
                    },
                    zero,
                    v,
                )?;
                self.reference("imre_int_release", v)?;
                Ok(result)
            }
            ExprKind::Call(i, args) => self.direct_call(*i, args),
            ExprKind::Scope { body, value, clear } => {
                self.suite(body)?;
                let result = self.expr(value)?;
                self.clear(clear)?;
                Ok(result)
            }
            _ => Err("unsupported integer expression".into()),
        }
    }

    fn direct_call(&mut self, i: usize, args: &ir::CallArgs) -> Result<Value, String> {
        let mut values = args
            .values
            .iter()
            .map(|arg| self.expr(arg))
            .collect::<Result<Vec<_>, _>>()?;
        ir::reorder_operands(&mut values, &mut args.order.clone());
        let result = self
            .call(self.ids[i], &values)
            .expect("internal function has one return value");
        let pending = self.word("imre_error_pending", &[], I32)?;
        self.check_error(pending)?;
        Ok(result)
    }

    fn arithmetic(&mut self, tir: IntegerTir, a: Value, b: Value) -> Result<Value, String> {
        // Compute twice the mathematical result. Signed overflow of that
        // doubled value is exactly overflow of the 63-bit signed payload.
        let x = self.b.ins().band_imm_s(a, -2);
        let y = self.b.ins().band_imm_s(b, -2);
        let op = match tir {
            IntegerTir::Immediate { op, .. } => {
                let doubled = match op {
                    Arithmetic::Add => self.b.ins().iadd(x, y),
                    Arithmetic::Subtract => self.b.ins().isub(x, y),
                    Arithmetic::Multiply => {
                        let rhs = self.b.ins().sshr_imm_s(b, 1);
                        self.b.ins().imul(x, rhs)
                    }
                };
                return Ok(self.b.ins().bor_imm_s(doubled, 1));
            }
            IntegerTir::GuardedTagged { op } => op,
        };
        let (doubled, overflow) = match op {
            Arithmetic::Add => self.b.ins().sadd_overflow(x, y),
            Arithmetic::Subtract => self.b.ins().ssub_overflow(x, y),
            Arithmetic::Multiply => {
                let rhs = self.b.ins().sshr_imm_s(b, 1);
                self.b.ins().smul_overflow(x, rhs)
            }
        };
        let tagged = self.b.ins().bor_imm_s(doubled, 1);
        let both = self.b.ins().band(a, b);
        let tag = self.b.ins().band_imm_s(both, 1);
        let heap = self.b.ins().icmp_imm_s(IntCC::Equal, tag, 0);
        let slow = self.b.ins().bor(heap, overflow);
        let fallback = self.b.create_block();
        let join = self.b.create_block();
        self.b.append_block_param(join, I64);
        self.b
            .ins()
            .brif(slow, fallback, &[], join, &[tagged.into()]);
        self.b.switch_to_block(fallback);
        self.b.set_cold_block(fallback);
        let code = self.b.ins().iconst(
            I32,
            match op {
                Arithmetic::Add => 0,
                Arithmetic::Subtract => 1,
                Arithmetic::Multiply => 2,
            },
        );
        let promoted = self.word("imre_int_binary", &[a, b, code], I64)?;
        self.b.ins().jump(join, &[promoted.into()]);
        self.b.switch_to_block(join);
        Ok(self.b.block_params(join)[0])
    }

    fn condition(&mut self, test: &Expr) -> Result<Value, String> {
        let ExprKind::Compare(values, ops) = &test.kind else {
            return Err("expected an integer comparison".into());
        };
        // The specialization pass generates a chained bound check. Only
        // evaluate both comparisons eagerly when all operands are inert.
        if ops.len() > 1
            && !values.iter().all(|v| {
                matches!(v.kind, ExprKind::Local(_)) || v.tagged_integer_literal().is_some()
            })
        {
            return Err("effectful chained comparison".into());
        }
        let mut a = self.expr(&values[0])?;
        let mut result = self.b.ins().iconst(I8, 1);
        for (op, next) in ops.iter().zip(&values[1..]) {
            let cc = match op {
                CmpOp::Lt => IntCC::SignedLessThan,
                CmpOp::LtE => IntCC::SignedLessThanOrEqual,
                CmpOp::Gt => IntCC::SignedGreaterThan,
                CmpOp::GtE => IntCC::SignedGreaterThanOrEqual,
                CmpOp::Eq => IntCC::Equal,
                CmpOp::NotEq => IntCC::NotEqual,
                _ => return Err("unsupported comparison".into()),
            };
            let b = self.expr(next)?;
            let order = self.word("imre_int_compare", &[a, b], I32)?;
            let cmp = self.b.ins().icmp_imm_s(cc, order, 0);
            result = self.b.ins().band(result, cmp);
            self.reference("imre_int_release", a)?;
            a = b;
        }
        self.reference("imre_int_release", a)?;
        Ok(result)
    }

    fn suite(&mut self, stmts: &[Statement]) -> Result<(), String> {
        for stmt in stmts {
            match stmt {
                Statement::Clear(slot) => self.clear(&[*slot])?,
                Statement::Scope { body, clear } => {
                    self.suite(body)?;
                    self.clear(clear)?;
                }
                Statement::Assign(slot, expr) => {
                    let v = self.expr(expr)?;
                    self.assign(*slot, v)?;
                }
                Statement::Expr(expr) => match &expr.kind {
                    ExprKind::Builtin(Builtin::Print, args) if args.len() == 1 => {
                        let v = self.expr(&args[0])?;
                        self.runtime("imre_print_int", &[v], None)?;
                        self.reference("imre_int_release", v)?;
                        let pending = self.word("imre_error_pending", &[], I32)?;
                        self.check_error(pending)?;
                    }
                    ExprKind::Call(i, args) if expr.ty == Type::None => {
                        self.direct_call(*i, args)?;
                    }
                    ExprKind::None => {}
                    _ => {
                        let v = self.expr(expr)?;
                        self.reference("imre_int_release", v)?;
                    }
                },
                Statement::If(test, yes, no) => {
                    let cond = self.condition(test)?;
                    let then_block = self.b.create_block();
                    let else_block = self.b.create_block();
                    let done = self.b.create_block();
                    self.b.ins().brif(cond, then_block, &[], else_block, &[]);
                    for (block, branch) in [(then_block, yes), (else_block, no)] {
                        self.b.switch_to_block(block);
                        self.suite(branch)?;
                        self.b.ins().jump(done, &[]);
                    }
                    self.b.switch_to_block(done);
                }
                Statement::For { .. } => self.range(stmt)?,
                Statement::Return(_) => return Err("only a final return is supported".into()),
                _ => return Err("unsupported statement in integer program".into()),
            }
        }
        Ok(())
    }

    fn range(&mut self, stmt: &Statement) -> Result<(), String> {
        let Statement::For {
            target,
            cursor,
            stop,
            step,
            args,
            body,
            orelse,
        } = stmt
        else {
            unreachable!()
        };
        let (start, end, stride) = match args.as_slice() {
            [end] => (None, end, None),
            [start, end] => (Some(start), end, None),
            [start, end, stride] => (Some(start), end, Some(stride)),
            _ => return Err("invalid range arguments".into()),
        };
        let increment = match stride {
            None => 1,
            Some(v) => v
                .tagged_integer_literal()
                .filter(|n| *n != 0)
                .ok_or("range step must be a nonzero small integer literal")?,
        };
        let initial = match start {
            Some(expr) => self.expr(expr)?,
            None => self.b.ins().iconst(I64, 1),
        };
        let limit = self.expr(end)?;
        self.assign(*cursor, initial)?;
        self.assign(*stop, limit)?;
        let delta = self.b.ins().iconst(I64, (increment << 1) | 1);
        self.assign(*step, delta)?;
        let header = self.b.create_block();
        let iteration = self.b.create_block();
        let done = self.b.create_block();
        self.b.ins().jump(header, &[]);
        self.b.switch_to_block(header);
        // Poll the same AtomicBool as LLVM, including at the exhaustion check.
        // Calling into the runtime is only necessary when a signal is pending.
        let flag = self
            .object
            .declare_data("imre_signal_tripped", Linkage::Import, true, false)
            .map_err(diagnostic)?;
        let symbol = self.object.declare_data_in_func(flag, self.b.func);
        let ptr = self.b.ins().symbol_value(I64, symbol);
        let tripped = self
            .b
            .ins()
            .atomic_load(I8, cranelift_codegen::ir::MemFlagsData::new(), ptr);
        let handler = self.b.create_block();
        let test = self.b.create_block();
        self.b.ins().brif(tripped, handler, &[], test, &[]);
        self.b.switch_to_block(handler);
        self.b.set_cold_block(handler);
        let interrupted = self.word("imre_typed_interrupt", &[], I8)?;
        self.check_error(interrupted)?;
        self.b.ins().jump(test, &[]);
        self.b.switch_to_block(test);
        let current = self.b.use_var(self.locals[*cursor]);
        let limit = self.b.use_var(self.locals[*stop]);
        let small = self.ranges.range_cursor(stmt).is_some();
        let cc = if increment > 0 {
            IntCC::SignedLessThan
        } else {
            IntCC::SignedGreaterThan
        };
        let more = if small {
            self.b.ins().icmp(cc, current, limit)
        } else {
            let cmp = self.word("imre_int_compare", &[current, limit], I32)?;
            self.b.ins().icmp_imm_s(cc, cmp, 0)
        };
        self.b.ins().brif(more, iteration, &[], done, &[]);
        self.b.switch_to_block(iteration);
        let visible = self.read(*cursor)?;
        self.assign(*target, visible)?;
        self.suite(body)?;
        let next = if small {
            self.b.ins().iadd_imm_s(current, increment << 1)
        } else {
            self.arithmetic(
                IntegerTir::GuardedTagged {
                    op: Arithmetic::Add,
                },
                current,
                delta,
            )?
        };
        self.assign(*cursor, next)?;
        self.b.ins().jump(header, &[]);
        self.b.switch_to_block(done);
        self.suite(orelse)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    #[test]
    fn both_backends_consume_identical_integer_decisions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("squares.py");
        for (stop, kind, opcode) in [
            ("n", "guarded_tagged", "smul_overflow"),
            ("10", "immediate", "imul"),
        ] {
            fs::write(&path,format!("def squares(n: int) -> int:\n    total = 0\n    for i in range({stop}):\n        total += i * i\n    return total\nprint(squares(10))\n")).unwrap();
            let llvm = crate::explain_file(&path).unwrap();
            let cl = crate::explain_cranelift(&path).unwrap();
            assert_eq!(cl["schema"], "imre.tir/1");
            assert!(cl.get("llvm_ir").is_none());
            for field in ["sources", "checked_ir_snapshots", "passes"] {
                assert_eq!(cl[field], llvm[field]);
            }
            let decisions = |report: &serde_json::Value| {
                report["emissions"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| (e["origin"].clone(), e["tir"].clone(), e["facts"].clone()))
                    .collect::<Vec<_>>()
            };
            assert_eq!(decisions(&cl), decisions(&llvm));
            let product = cl["emissions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["tir"]["op"] == "multiply")
                .unwrap();
            assert_eq!(product["tir"]["representation"], kind);
            assert!(product["clif"].as_str().unwrap().contains(opcode));
        }
    }

    #[test]
    fn unsupported_program_does_not_use_llvm() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("text.py");
        fs::write(&path, "print('hello')\n").unwrap();
        let refusal = crate::explain_cranelift(&path).unwrap_err();
        assert!(
            refusal.contains("Cranelift") && refusal.contains("Str"),
            "{refusal}"
        );
        assert!(crate::explain_file(&path).is_ok());
    }
}
