use super::*;

impl Emit<'_> {
    fn function_view(
        &self,
        binding: FunctionBinding,
        source: &View,
        instance: Option<&View>,
        dst: Ty,
    ) -> ResultC<String> {
        use FunctionOperand::*;
        let object = || instance.map(|x| x.code.as_str()).ok_or("missing instance");
        let code = match binding.operand {
            Value => source.code.clone(),
            Erased => "0".into(),
            Instance => object()?.into(),
            Pair => format!("({}){{{}, {}}}", t(binding.ty), object()?, source.code),
            Receiver => format!("({}).receiver", source.code),
            Environment => format!("({}).env", source.code),
        };
        self.convert(&View::new(binding.ty, code), dst)
    }

    fn missing_on_none(name: &str, op: Op) -> String {
        let suffix = if matches!(op, Op::Set(_) | Op::Delete(_)) {
            " and no __dict__ for setting new attributes"
        } else {
            ""
        };
        format!("'NoneType' object has no attribute '{name}'{suffix}")
    }

    fn require_receiver(&self, out: &mut String, v: Value, receiver: &View, n: Symbol) {
        if matches!(self.layout(receiver.ty), Layout::Nullable(_)) {
            let message = quoted(&Self::missing_on_none(
                self.p.program.name(n),
                self.code().op(v),
            ));
            writeln!(
                out,
                " if (!{}) fail(&IM_AttributeError,{message});",
                receiver.code
            )
            .unwrap();
        }
    }

    fn missing_message(&self, receiver: &View, name: Symbol) -> String {
        let name = self.p.program.name(name);
        let program = self.p.program;
        let ty = self.layout(receiver.ty);
        match ty {
            Layout::Target(imre_analysis::Kind::Class(c), _) => format!(
                "type object '{}' has no attribute '{name}'",
                program.name(program.class(*c).name)
            ),
            Layout::Nullable(c) | Layout::Record(c) => format!(
                "'{}' object has no attribute '{name}'",
                program.name(program.class(*c).name)
            ),
            // A method forwards unresolved attributes to its function.
            Layout::Target(
                imre_analysis::Kind::Method(..) | imre_analysis::Kind::BoundClass(..),
                _,
            ) => format!("'function' object has no attribute '{name}'"),
            Layout::Target(k, _)
                if let Some(label) = k.python_type().and_then(|ty| ty.class_name(program)) =>
            {
                format!("'{label}' object has no attribute '{name}'")
            }
            _ => format!("'NoneType' object has no attribute '{name}'"),
        }
    }

    pub(super) fn action(&self, v: Value, inst: &Inst, out: &mut String) -> ResultC<()> {
        let raw = self.code().args(v);
        let mut args = raw.iter().map(|&x| self.view(x)).collect::<Vec<_>>();
        let dest = self.view(v);
        if matches!(inst.action, Action::SetIndex(_))
            && let Some(choice) = self
                .p
                .store_choices
                .get(&imre_analysis::Site::new(self.f, v))
        {
            let invert = if choice.when_true { "" } else { "!" };
            args[2].code = format!(
                "({invert}{} ? {} : {})",
                local(choice.test),
                args[2].code,
                local(choice.previous)
            );
        }
        if let Action::Dispatch(arms) = &inst.action {
            let input = args[0].clone();
            let Layout::Variant(tags) = self.layout(input.ty) else {
                return Err("dispatch without variant".into());
            };
            writeln!(out, " switch ({}.tag) {{", input.code).unwrap();
            for (index, (&(_, part), action)) in tags.iter().zip(arms).enumerate() {
                args[0] = self.arm(&input, index, part);
                let value = View::new(action.ty, format!("selected_{}", v.index()));
                writeln!(out, " case {index}: {{ {} {};", t(action.ty), value.code).unwrap();
                self.selected(v, action, &args, &value, out)?;
                writeln!(
                    out,
                    " {}={}; break; }}",
                    dest.code,
                    self.convert(&value, dest.ty)?
                )
                .unwrap();
            }
            out.push_str(" default: fail(&IM_RuntimeError,\"invalid dispatch tag\");\n }\n");
            return Ok(());
        }
        self.selected(v, inst, &args, &dest, out)
    }

    fn selected(
        &self,
        v: Value,
        inst: &Inst,
        args: &[View],
        result: &View,
        out: &mut String,
    ) -> ResultC<()> {
        let dst = inst.ty;
        let dest = &result.code;
        let text = |s| self.p.program.name(s);
        use Action::*;
        match inst.allocation {
            Allocation::Frame => writeln!(
                out,
                " {dest}=&stack_{dest}; memset({dest},0,sizeof(*{dest}));"
            )
            .unwrap(),
            // The allocated cell is a field of a value, not its result address.
            Allocation::Managed if matches!(inst.action, MakeProperty(_)) => (),
            Allocation::Managed => {
                writeln!(out, " {dest}=(__typeof__({dest}))heap(sizeof(*{dest}));").unwrap()
            }
            Allocation::Region => {
                let Some(c) = self.p.region_for(self.f) else {
                    return Err("missing region argument".into());
                };
                writeln!(out, " {dest}=im_take_{}(area);", c.index()).unwrap()
            }
            Allocation::Buffer => {
                let root = imre_analysis::Site::new(self.f, v);
                let owner = self.p.buffers[&root].owner;
                if root == owner {
                    writeln!(out, " {dest}=&room_{dest};").unwrap()
                } else {
                    writeln!(out, " {dest}=result_space;").unwrap()
                }
            }
            Allocation::None | Allocation::Packed => (),
        }
        let rhs = match &inst.action {
            Metadata(imre_analysis::Metadata::Class) => self.type_of(&args[0], dst)?,
            Metadata(key) => self.metadata_text(*key, &args[0])?,
            FunctionField(f) => self.function_field(*f, self.code().op(v), args, dst, out)?,
            Exception => "pending".into(),
            Traceback => "0".into(),
            CheckDispatch | CheckPattern => "0".into(),
            Render(field) => self.render(self.p.program.formats[field.index()], &args[0])?,
            OperandError(op) => self.operand_error(*op, args)?,
            EndHandler => {
                writeln!(out, " end_handler({});", args[0].code).unwrap();
                "0".into()
            }
            StopValue => self.convert(
                &View::new(
                    self.p.stop_value.ok_or("missing StopIteration payload")?,
                    format!("im_stop_value({})", args[0].code),
                ),
                dst,
            )?,
            Sent => "sent".into(),
            ActiveError => {
                let text = "No active exception to reraise";
                let absent = unwind::error(
                    ErrorClass::RuntimeError,
                    &format!("(text){{{},{}}}", quoted(text), text.len()),
                );
                format!("(handled ? *handled : {absent})")
            }
            Native(Builtin::SysException) => {
                if args.len() != 1 {
                    return Err("sys.exception takes no arguments".into());
                }
                if let Some(error) = self.code().context(v) {
                    self.convert(&self.view(error), dst)?
                } else {
                    let value = self.convert(&View::new(Ty::EXCEPTION, "(*handled)"), dst)?;
                    let empty = self.convert(&View::new(Ty::NONE, "0"), dst)?;
                    format!("(handled ? {value} : {empty})")
                }
            }
            Handles => self.handles(&args[0], &args[1])?,
            Dispatch(_) => return Err("nested dispatch in physical plan".into()),
            Rejected(kind) => {
                let site = imre_analysis::Site::new(self.f, v);
                let message = quoted(&self.p.analysis.rejected[&(site, *kind)].message);
                writeln!(out, " fail(&IM_TypeError,{message});").unwrap();
                return Ok(());
            }
            NotCallable(name) => {
                let message = quoted(&format!("'{name}' object is not callable"));
                writeln!(out, " fail(&IM_TypeError,{message});").unwrap();
                return Ok(());
            }
            MissingAttribute(n) => {
                self.require_receiver(out, v, &args[0], *n);
                let message = if args[0].ty == Ty::NONE {
                    quoted(&Self::missing_on_none(text(*n), self.code().op(v)))
                } else {
                    quoted(&self.missing_message(&args[0], *n))
                };
                writeln!(out, " fail(&IM_AttributeError,{message});").unwrap();
                return Ok(());
            }
            TupleBoundsError => {
                out.push_str(" fail(&IM_IndexError,\"tuple index out of range\");\n");
                return Ok(());
            }
            Parameter => return Err("unexpected parameter in instruction stream".into()),
            Token | Argv => "0".into(),
            DefineClass(c) => {
                let info = self.p.program.class(*c);
                for (&n, value) in info.members.iter().zip(&args[info.base_count..]) {
                    let key = Place::ClassMember(*c, n);
                    // Published once into zero-initialized storage. An absent
                    // entry leaves lookup free to continue along the MRO.
                    if value.ty == Ty::UNBOUND {
                        continue;
                    }
                    let s = slot(key);
                    let storage = self.p.slot(key);
                    let publish = |arm: &View| {
                        let view = imre_analysis::FunctionView::publish(text(n));
                        let binding = self.p.types.binding(view, arm.ty, storage)?;
                        let rhs = self.function_view(binding, arm, None, storage)?;
                        Ok::<_, String>(self.publish_name(n, arm, rhs))
                    };
                    if self.p.needs_flag(key) {
                        let present = self.each(value, |arm| {
                            if arm.ty == Ty::UNBOUND {
                                return Ok("false".into());
                            }
                            let rhs = publish(arm)?;
                            Ok(format!("(({s}=({rhs})),true)"))
                        })?;
                        writeln!(out, " has_{s}={present};").unwrap();
                    } else {
                        let rhs = self.each(value, publish)?;
                        writeln!(out, " {s}={rhs};").unwrap();
                    }
                }
                "0".into()
            }
            Lookup { name, candidates } => {
                let receiver = &args[0];
                self.require_receiver(out, v, receiver, *name);
                for &key in candidates {
                    let prefix = if matches!(key, Place::Field(..)) {
                        format!("{}->", receiver.code)
                    } else {
                        String::new()
                    };
                    let s = slot(key);
                    let raw = View::new(self.p.slot(key), format!("{prefix}{s}"));
                    let rhs = self.each(&raw, |arm| {
                        let binding = self.p.types.member_binding(key, receiver.ty, arm.ty, dst)?;
                        self.function_view(binding, arm, Some(receiver), dst)
                    })?;
                    if self.p.needs_flag(key) {
                        write!(out, " if ({prefix}has_{s}) {{ {dest}={rhs}; }} else").unwrap();
                    } else {
                        writeln!(out, " {{ {dest}={rhs}; }}").unwrap();
                        return Ok(());
                    }
                }
                let message = quoted(&self.missing_message(receiver, *name));
                writeln!(out, " fail(&IM_AttributeError,{message});").unwrap();
                return Ok(());
            }
            Loaded(key) => {
                let m = self.p.program.modules[key];
                if m.init != Program::ENTRY {
                    let missing = if self.p.bodies[m.init.index()].is_none() {
                        "true".to_owned()
                    } else {
                        format!("!im_state_{}", m.file.index())
                    };
                    writeln!(
                        out,
                        " if ({missing}) fail(&IM_KeyError,{});",
                        quoted(text(*key))
                    )
                    .unwrap();
                }
                "0".into()
            }
            ImportAll(module) => {
                let p = self.p.program;
                let source = p.modules[module].file;
                let target = p.function(self.f).file;
                let explicit = p.star_sources[&source].is_some();
                for &name in self.p.analysis.export_names(p, source) {
                    let src = Place::Global(source, name);
                    let dst = Place::Global(target, name);
                    let field = slot(src);
                    let guarded = self.p.needs_flag(src);
                    if explicit && guarded {
                        let message = quoted(&format!(
                            "module '{}' has no attribute '{}'",
                            text(*module),
                            text(name)
                        ));
                        if !self.p.slots.contains_key(&src) {
                            writeln!(out, " fail(&IM_AttributeError,{message});").unwrap();
                            break;
                        }
                        writeln!(
                            out,
                            " if (!has_{field}) fail(&IM_AttributeError,{message});"
                        )
                        .unwrap();
                    }
                    // Implicit copies skip missing or deleted names and
                    // leave any previous destination binding intact.
                    let dest = slot(dst);
                    let value = self.convert(
                        &View::new(self.p.slot(src), field.clone()),
                        self.p.slot(dst),
                    )?;
                    let mut publish = format!("{dest}={value};");
                    if self.p.needs_flag(dst) {
                        write!(publish, " has_{dest}=true;").unwrap();
                    }
                    if guarded && !explicit {
                        writeln!(out, " if (has_{field}) {{ {publish} }}").unwrap();
                    } else {
                        writeln!(out, " {publish}").unwrap();
                    }
                }
                "0".into()
            }
            Import {
                module,
                conditional,
            } => {
                let m = self.p.program.modules[module];
                if m.init != Program::ENTRY {
                    if *conditional {
                        let (parent, leaf) = m.parent.ok_or("missing package")?;
                        write!(out, " if (!has_{})", slot(Place::Global(parent, leaf))).unwrap();
                    }
                    let context = if self.p.analysis.frame(m.init).observes_handler() {
                        self.handled(v)
                    } else {
                        String::new()
                    };
                    writeln!(out, " im_import_{}({context});", m.file.index()).unwrap();
                }
                "0".into()
            }
            Constant(c) => self.constant(*c, dst)?,
            Flag(b) => b.to_string(),
            Integer(n) => {
                let raw = text(*n);
                if let Some(n) = literal_word(raw, self.p.analysis.policy) {
                    let word = format!("signed_bits(UINT64_C({}))", n as u64);
                    self.convert(&View::new(Ty::WORD, word), dst)?
                } else if dst == Ty::INTEGER {
                    let clean = raw.replace('_', "");
                    let literal = if let Some(rest) = clean
                        .strip_prefix("0o")
                        .or_else(|| clean.strip_prefix("0O"))
                    {
                        format!("0{rest}")
                    } else {
                        clean
                    };
                    format!("literal_integer({})", quoted(&literal))
                } else {
                    return Err("integer literal incompatible with layout".into());
                }
            }
            Imaginary(n) => {
                let im = text(*n)
                    .parse::<f64>()
                    .map_err(|_| "bad imaginary literal")?;
                format!("cx(0,from_bits(UINT64_C({})))", im.to_bits())
            }
            ComplexPart { imaginary } => format!(
                "({}).{}",
                args[0].code,
                if *imaginary { "imag" } else { "real" }
            ),
            Float(n) => {
                let value = text(*n).parse::<f64>().map_err(|_| "bad float literal")?;
                format!("from_bits(UINT64_C({}))", value.to_bits())
            }
            Format(mode) => self.formatted(*mode, &args[0])?,
            Require(rule) => self.require(*rule, &args[0])?,
            Output => format!("({},0)", self.print(&args[0])?),
            JoinSpan => self.join_text(args),
            RepeatSpan => {
                let (s, n) = if args[0].ty.span() {
                    (&args[0].code, &args[1])
                } else {
                    (&args[1].code, &args[0])
                };
                format!(
                    "repeat_text({s},{},{})",
                    self.as_int(n, Ty::WORD)?,
                    dst == Ty::BYTES
                )
            }
            Bytes(id) => {
                let data = self.p.program.bytes.get(*id);
                format!("(text){{{},{}}}", quoted_bytes(data), data.len())
            }
            Text(s) => format!("(text){{{},{}}}", quoted(text(*s)), text(*s).len()),
            Fallback => self.each(&args[0], |arm| {
                self.convert(if arm.ty == Ty::UNBOUND { &args[1] } else { arm }, dst)
            })?,
            Local(n) => {
                let x = &args[0];
                let guard = match self.layout(x.ty) {
                    Layout::Unbound => Some("true".to_string()),
                    Layout::Variant(arms) => arms
                        .iter()
                        .position(|(_, t)| *t == Ty::UNBOUND)
                        .map(|i| format!("{}.tag=={i}", x.code)),
                    _ => None,
                };
                if let Some(guard) = guard {
                    let (kind, message) = if self.f == Program::ENTRY
                        || matches!(self.code().op(v), Op::ReadName(_))
                    {
                        ("NameError", format!("name '{}' is not defined", text(*n)))
                    } else {
                        (
                            "UnboundLocalError",
                            format!(
                                "cannot access local variable '{}' where it is not associated with a value",
                                text(*n)
                            ),
                        )
                    };
                    writeln!(out, " if ({guard}) fail(&IM_{kind},{});", quoted(&message)).unwrap();
                    if x.ty == Ty::UNBOUND {
                        return Ok(());
                    }
                }
                self.convert(x, dst)?
            }
            Load(key) | Store(key) | Delete(key) => {
                let storage = self.p.slot(*key);
                let field = slot(*key);
                let (prefix, kind, desc) = match key {
                    Place::Registered(n) if matches!(self.code().op(v), Op::Import(_)) => (
                        String::new(),
                        "ModuleNotFoundError",
                        format!("No module named '{}'", text(*n)),
                    ),
                    Place::Registered(n) => (String::new(), "KeyError", format!("'{}'", text(*n))),
                    Place::ClassMember(c, n) => (
                        String::new(),
                        "AttributeError",
                        format!(
                            "type object '{}' has no attribute '{}'",
                            text(self.p.program.class(*c).name),
                            text(*n)
                        ),
                    ),
                    Place::Field(c, n) => {
                        let class = text(self.p.program.class(*c).name);
                        let receiver = &args[0];
                        self.require_receiver(out, v, receiver, *n);
                        (
                            format!("{}->", receiver.code),
                            "AttributeError",
                            format!("'{class}' object has no attribute '{}'", text(*n)),
                        )
                    }
                    Place::Global(_, n) if matches!(self.code().op(v), Op::From(_)) => (
                        String::new(),
                        "ImportError",
                        format!("cannot import name '{}'", text(*n)),
                    ),
                    Place::Global(_, n)
                        if matches!(self.code().op(v), Op::Get(_) | Op::Set(_) | Op::Delete(_)) =>
                    {
                        (
                            String::new(),
                            "AttributeError",
                            format!("module has no attribute '{}'", text(*n)),
                        )
                    }
                    Place::Global(_, n) => (
                        String::new(),
                        "NameError",
                        format!("name '{}' is not defined", text(*n)),
                    ),
                    _ => return Err("invalid memory operand".into()),
                };
                if matches!(inst.action, Store(_)) {
                    let next = self.convert(args.last().unwrap(), storage)?;
                    writeln!(out, " {prefix}{field} = {next};").unwrap();
                    if self.p.needs_flag(*key) {
                        writeln!(out, " {prefix}has_{field}=true;").unwrap();
                    }
                    "0".into()
                } else {
                    let outer = if self.p.needs_flag(*key)
                        && matches!(self.code().op(v), Op::LoadGlobal(_))
                    {
                        args.first()
                    } else {
                        None
                    };
                    if self.p.needs_flag(*key) && outer.is_none() {
                        writeln!(
                            out,
                            " if (!{prefix}has_{field}) fail(&IM_{kind},{});",
                            quoted(&desc)
                        )
                        .unwrap();
                    }
                    if matches!(inst.action, Delete(_)) {
                        writeln!(
                            out,
                            " {prefix}{field}=({}){{0}}; {prefix}has_{field}=false;",
                            t(storage)
                        )
                        .unwrap();
                        "0".into()
                    } else {
                        let value =
                            self.convert(&View::new(storage, format!("{prefix}{field}")), dst)?;
                        if let Some(outer) = outer {
                            format!("(has_{field}?({value}):({}))", self.convert(outer, dst)?)
                        } else {
                            value
                        }
                    }
                }
            }
            Forward => self.convert(&args[0], dst)?,
            Receiver => self.convert(&args[0], self.p.types.payload(dst))?,
            Cell => return Ok(()),
            Capture(_) if self.p.direct_environment(self.f) => "env".into(),
            Capture(key) => format!("env->{}", slot(*key)),
            ReadCell | StoreCell if matches!(self.layout(args[0].ty), Layout::Frozen(_)) => {
                let Layout::Frozen(value) = self.layout(args[0].ty) else {
                    unreachable!()
                };
                let s = &args[0].code;
                if matches!(inst.action, StoreCell) {
                    writeln!(out, " {s}={};", self.convert(&args[1], *value)?).unwrap();
                    "0".into()
                } else {
                    self.convert(&View::new(*value, s), dst)?
                }
            }
            ReadCell | DeleteCell | StoreCell => {
                let cell = &args[0];
                let s = &cell.code;
                let Layout::Cell(value) = self.layout(cell.ty) else {
                    return Err("invalid lexical cell".into());
                };
                if matches!(inst.action, StoreCell) {
                    writeln!(
                        out,
                        " {s}->value={}; {s}->ready=true;",
                        self.convert(&args[1], *value)?
                    )
                    .unwrap();
                    "0".into()
                } else {
                    let kind = if matches!(self.code().op(self.code().args(v)[0]), Op::Cell(_)) {
                        "UnboundLocalError"
                    } else {
                        "NameError"
                    };
                    writeln!(
                        out,
                        " if (!{s}->ready) fail(&IM_{kind},\"empty lexical binding\");"
                    )
                    .unwrap();
                    if matches!(inst.action, DeleteCell) {
                        writeln!(
                            out,
                            " {s}->ready=false; memset(&{s}->value,0,sizeof({s}->value));"
                        )
                        .unwrap();
                        "0".into()
                    } else if *value == Ty::ERASED && dst == Ty::NONE {
                        "0".into()
                    } else {
                        self.convert(&View::new(*value, format!("{s}->value")), dst)?
                    }
                }
            }
            Function(f) if self.p.direct_environment(*f) => {
                self.convert(&args[0], self.p.types.payload(dst))?
            }
            Function(f) => {
                let environment = self.p.environment(*f).is_some();
                let def = self.p.program.function(*f);
                let fields = def
                    .defaults
                    .iter()
                    .map(|&n| Place::Default(*f, n))
                    .chain(def.captures.iter().map(|&n| Place::Capture(*f, n)));
                for (key, value) in fields.zip(args) {
                    let s = slot(key);
                    let expr = self.convert(value, self.p.slot(key))?;
                    if environment {
                        writeln!(out, " {dest}->{s}={expr};").unwrap();
                    } else {
                        writeln!(out, " {s}={expr};").unwrap();
                        if self.p.needs_flag(key) {
                            writeln!(out, " has_{s}=true;").unwrap();
                        }
                    }
                }
                if environment {
                    return Ok(());
                }
                "0".into()
            }
            New(_, ctor) => {
                if let Some(call) = ctor {
                    let code = self.call(v, call, &args[0], result, out)?;
                    let ty = self.p.body(call.callee).result;
                    if ty == Ty::NONE {
                        writeln!(out, " (void){code};").unwrap();
                    } else {
                        let result = View::new(ty, format!("init_{dest}"));
                        writeln!(out, " {} {}={code};", t(ty), result.code).unwrap();
                        let invalid = self.each(&result, |arm| {
                            Ok(match self.layout(arm.ty) {
                                Layout::None => "false".to_string(),
                                Layout::Nullable(_) => format!("{}!=NULL", arm.code),
                                _ => "true".to_string(),
                            })
                        })?;
                        writeln!(
                            out,
                            " if ({invalid}) fail(&IM_TypeError,\"__init__() must return None\");"
                        )
                        .unwrap();
                    }
                }
                return Ok(());
            }
            Direct(call) => {
                let code = self.call(v, call, &args[0], result, out)?;
                let site = ReuseSite::Call(imre_analysis::Site::new(self.f, v));
                let code = self.reuse_call(out, site, code, |i| match call.inputs[i] {
                    Input::Value(x) => Ok(self.view(x)),
                    _ => Err("expected an evaluated key".into()),
                })?;
                let ty = self.p.body(call.callee).result;
                if let Some(source) = self.p.analysis.frame(call.callee).returned_value(call) {
                    writeln!(out, " (void){code};").unwrap();
                    self.convert(&self.view(source), dst)?
                } else if ty == dst {
                    code
                } else {
                    let result = format!("ret_{}", v.index());
                    writeln!(out, " {} {result}={code};", t(ty)).unwrap();
                    self.convert(&View::new(ty, result), dst)?
                }
            }
            Truncate => format!("(word)({})", args[1].code),
            MakeProperty(id) => self.make_property(*id, args)?,
            PropertyMember(member) => self.property_member(*member, &args[0], dst)?,
            PropertyAccess { owner, slot, field } => {
                self.property_access(out, *owner, *slot, *field, dst)?
            }
            EditField(key) => self.edit_field(&args[0], text(*key), args.get(1))?,
            HandleField(field) => {
                use imre_ir::native::Projection;
                let s = &args[0].code;
                match *field {
                    Projection::Names(meta) => {
                        let tag = match self.layout(args[0].ty) {
                            Layout::Target(imre_analysis::Kind::SyntaxType(_), _) => s.clone(),
                            Layout::Handle(imre_ir::native::Handle::Node(c)) => (self
                                .p
                                .program
                                .syntax_kind(*c)
                                .ok_or("missing syntax class")?
                                as u8)
                                .to_string(),
                            _ => format!("im_syntax_tag({s})"),
                        };
                        format!("{}[{tag}]", super::schema::table(meta))
                    }
                    Projection::Field(slot, domain) => self.field_value(
                        s,
                        format!("im_field_at({s},{slot},-1)"),
                        domain,
                        dst,
                        None,
                    )?,
                    Projection::Children(slot, _) => format!("im_children({s},{slot})"),
                    Projection::Node(slot, _) => format!("im_child({s},{slot},-1)"),
                    Projection::Position(slot) => self.convert(
                        &View::new(Ty::WORD, format!("im_position({s},{slot})")),
                        dst,
                    )?,
                }
            }
            FunctionAttribute(view) => {
                let binding = self.p.types.binding(*view, args[0].ty, dst)?;
                self.function_view(binding, &args[0], None, dst)?
            }
            Native(b) if let Some(view) = imre_analysis::FunctionView::constructor(*b) => self
                .each(&args[1], |arm| {
                    let binding = self.p.types.binding(view, arm.ty, dst)?;
                    self.function_view(binding, arm, None, dst)
                })?,
            MakeError(k) => self.construct_error(*k, &args[1..])?,
            Native(Builtin::Open) => self.open_file(v, &args[1..], result, out)?,
            FileClosed => format!("(({})->file.owner.payload==NULL)", args[0].code),
            Member(imre_analysis::Member::File(method)) => {
                self.file_method(*method, args, result)?
            }
            Native(b) => {
                let named = match self.code().op(v) {
                    Op::CallNamed(keys) => self.p.program.keywords[keys.index()].as_slice(),
                    _ => &[],
                };
                self.native(*b, &args[1..], named, result, out)?
            }
            Sequence(plan) => {
                self.sequence(*plan, args, result, inst.allocation, out)?;
                return Ok(());
            }
            ReuseIterator => self.convert(args.last().unwrap(), dst)?,
            Member(imre_analysis::Member::Cursor(imre_analysis::CursorOp::Next)) => {
                self.native(Builtin::Next, args, &[], result, out)?
            }
            Member(imre_analysis::Member::Cursor(op)) => {
                self.resume_method(*op, args, result, out)?
            }
            Member(imre_analysis::Member::Span(method)) => {
                let keys = match self.code().op(v) {
                    Op::CallNamed(keys) | Op::Pull(Some(keys)) => {
                        self.p.program.keywords[keys.index()].as_slice()
                    }
                    _ => &[],
                };
                self.span_call(*method, args, keys, result, out)?
            }
            Member(imre_analysis::Member::Sort) => {
                let keys = match self.code().op(v) {
                    Op::CallNamed(keys) => self.p.program.keywords[keys.index()].as_slice(),
                    _ => &[],
                };
                self.sort(&args[0], &args[1..], keys, out)?;
                "0".into()
            }
            Member(m) => self.member(*m, args, result, out)?,
            Unary(op) => self.unary(*op, &args[0], dst)?,
            Binary(op, path) => self.planned_binary(*op, *path, &args[0], &args[1], dst)?,
            Compare(op) => self.compare(*op, &args[0], &args[1])?,
            Magnitude(op) => {
                use imre_ir::Compare::*;
                format!(
                    "cx_test({},{},{},{},{},{})",
                    args[0].code,
                    self.as_float(&args[1])?,
                    matches!(op, Lt | Le | Ne),
                    matches!(op, Eq | Le | Ge),
                    matches!(op, Gt | Ge | Ne),
                    *op == Ne
                )
            }
            Truth => self.truth(&args[0])?,
            Matches(tag) => self.each(&args[0], |x| {
                let expected = imre_analysis::Kind::from(*tag);
                Ok(match self.layout(x.ty) {
                    Layout::Nullable(c) if expected == imre_analysis::Kind::Record(*c) => {
                        format!("({}!=NULL)", x.code)
                    }
                    other => (other.exact_kind() == Some(expected)).to_string(),
                })
            })?,
            FitsIndex(limit) => {
                let s = &args[0].code;
                if args[0].ty == Ty::INTEGER {
                    format!("(!({s}).z && (bits)({s}).w<=UINT64_C({limit}))")
                } else {
                    format!("((bits)({s})<=UINT64_C({limit}))")
                }
            }
            Section(plan) => return self.section(plan, args, result, inst.allocation, out),
            Tuple
            | List
            | ListBuilder(_)
            | Set
            | Dict
            | Index(_)
            | SetIndex(_)
            | Unpack { .. }
            | Project(_)
            | Iterator
            | Advance
            | Delegate(_)
            | CloseDelegate
            | Completion
            | Ready
            | Item => {
                return self.collection(&inst.action, args, result, inst.allocation, out);
            }
        };
        writeln!(out, " {dest} = {rhs};").unwrap();
        Ok(())
    }

    pub(super) fn handled(&self, v: Value) -> String {
        self.code()
            .context(v)
            .map_or_else(|| "handled".into(), |x| format!("&{}", local(x)))
    }
    fn call(
        &self,
        v: Value,
        binding: &Call,
        receiver: &View,
        instance: &View,
        out: &mut String,
    ) -> ResultC<String> {
        let mut args = vec![];
        if let Some(c) = self.p.region_for(binding.callee) {
            args.push(if self.p.region_for(self.f) == Some(c) {
                "area".into()
            } else if self.p.regions[&c].proof.owners.contains(&self.f) {
                format!("&owned_{}", c.index())
            } else {
                return Err("region out of scope".into());
            });
        }
        if !self.p.program.function(binding.callee).body.is_generator()
            && self.p.analysis.frame(binding.callee).observes_handler()
        {
            args.push(self.handled(v));
        }
        if let Some(space) = self.p.result_buffer(binding.callee) {
            if space.owner.function != self.f {
                return Err("invalid buffer borrower".into());
            }
            args.push(format!("&room_{}", local(space.owner.value)));
        }
        let context = self.p.context(binding, receiver.ty)?;
        let env = context.map(|source| match source {
            Context::Function => receiver.code.clone(),
            Context::Bound => format!("({}).env", receiver.code),
            Context::Protocol(key) => slot(key),
        });
        if let Some(s) = &env {
            args.push(s.clone());
        }
        let params = self
            .p
            .program
            .function(binding.callee)
            .body
            .params(Body::ENTRY);
        let actual = |arg| match arg {
            Input::Value(v) => self.view(v),
            Input::Instance => instance.clone(),
            Input::Receiver if matches!(binding.target, imre_analysis::Kind::BoundClass(..)) => {
                View::new(self.p.types.receiver(receiver.ty), "0")
            }
            Input::Receiver if context == Some(Context::Bound) => View::new(
                self.p.types.receiver(receiver.ty),
                format!("({}).receiver", receiver.code),
            ),
            Input::Receiver => View::new(self.p.types.receiver(receiver.ty), &receiver.code),
            _ => unreachable!("verified positional argument"),
        };
        for (&formal, &input) in params.iter().zip(&binding.inputs) {
            let ty = self.p.body(binding.callee).ty(formal);
            let view = match input {
                Input::Value(_)
                    if ty == Ty::ERASED
                        && self.p.analysis.frame(binding.callee).erased_return()
                            == Some(formal) =>
                {
                    View::new(ty, "0")
                }
                Input::Value(_) | Input::Instance | Input::Receiver => actual(input),
                Input::Varargs | Input::Kwargs if ty == Ty::ERASED => View::new(ty, "0"),
                Input::Varargs | Input::Kwargs => {
                    let pack = View::new(ty, format!("pack_{}_{}", instance.code, formal.index()));
                    writeln!(out, " {} {};", t(ty), pack.code).unwrap();
                    let (action, values) = if input == Input::Varargs {
                        (
                            Action::Tuple,
                            binding
                                .positional()
                                .iter()
                                .copied()
                                .map(actual)
                                .collect::<Vec<_>>(),
                        )
                    } else {
                        let mut v = Vec::with_capacity(2 * binding.keywords().len());
                        for &(key, value) in binding.keywords() {
                            let key = self.p.program.name(key);
                            v.push(View::new(
                                Ty::TEXT,
                                format!("(text){{{},{}}}", quoted(key), key.len()),
                            ));
                            v.push(self.view(value));
                        }
                        (Action::Dict, v)
                    };
                    self.collection(&action, &values, &pack, Allocation::None, out)?;
                    pack
                }
                Input::Default(n) => {
                    let key = Place::Default(self.p.program.versions.definition(binding.callee), n);
                    let s = slot(key);
                    if env.is_none() && self.p.needs_flag(key) {
                        writeln!(
                            out,
                            " if (!has_{s}) fail(&IM_TypeError,\"uninitialized default\");"
                        )
                        .unwrap();
                    }
                    View::new(
                        self.p.slot(key),
                        env.as_ref()
                            .map_or_else(|| s.clone(), |e| format!("({e})->{s}")),
                    )
                }
            };
            args.push(self.convert(&view, ty)?);
        }
        Ok(format!("{}({})", name(binding.callee), args.join(", ")))
    }
}
