use super::*;

impl Emit<'_> {
    pub(super) fn print(&self, x: &View) -> ResultC<String> {
        self.each(x, |x| {
            let s = &x.code;
            if let Some(k) = self.layout(x.ty).exact_kind()
                && k.is_class()
            {
                return Ok(if matches!(k,imre_analysis::Kind::SyntaxType(_)){
                    format!("(void)printf(\"<class 'ast.%.*s'>\",(int)im_syntax_name({s}).n,im_syntax_name({s}).p)")
                } else if k == imre_analysis::Kind::ExceptionType {
                    let label=super::reflection::error_metadata(s,true);
                    format!("(void)printf(\"<class '%s'>\",({label}).p)")
                } else {
                    format!("print_text({})", self.class_text(k, x, Presentation::Str)?)
                });
            }
            Ok(match x.ty {
                Ty::NONE => "(void)fputs(\"None\",stdout)".into(),
                Ty::BOOL => format!("(void)fputs(({s}) ? \"True\" : \"False\",stdout)"),
                Ty::WORD => format!("print_word({s})"),
                Ty::INTEGER => format!("print_integer({s})"),
                Ty::FLOAT => format!("print_float({s})"),
                Ty::COMPLEX=>format!("print_complex({s})"),
                Ty::BYTES => format!("print_text(quote_bytes({s}))"),
                Ty::TEXT => format!("print_text({s})"),
                _ if matches!(
                    self.layout(x.ty),
                    Layout::Target(
                        imre_analysis::Kind::Ellipsis | imre_analysis::Kind::NotImplemented,
                        _
                    )
                ) =>
                {
                    format!("print_text({})", self.formatted(Presentation::Str, x)?)
                }
                _ if matches!(self.layout(x.ty), Layout::Tuple(_) | Layout::List(..)|Layout::Handle(imre_ir::native::Handle::Names)) => {
                    format!("print_text({})", self.formatted(Presentation::Str, x)?)
                }
                Ty::EXCEPTION => format!("print_text(({s}).detail)"),
                _ => return Err(format!("no print support for {:?}", self.layout(x.ty))),
            })
        })
    }

    fn print_call(&self, args: &[View], keys: &[Symbol], out: &mut String) -> ResultC<()> {
        let (args, named) = args.split_at(args.len() - keys.len());
        let mut sep = "putchar(' ')".to_owned();
        let mut end = "putchar('\\n')".to_owned();
        for (&key, v) in keys.iter().zip(named) {
            let field = match self.p.program.name(key) {
                "sep" => &mut sep,
                "end" => &mut end,
                _ => return Err("unsupported print parameter".into()),
            };
            match v.ty {
                Ty::NONE => (),
                Ty::TEXT => *field = self.print(v)?,
                _ => return Err("invalid print delimiter".into()),
            }
        }
        for (i, arg) in args.iter().enumerate() {
            if i > 0 {
                writeln!(out, " {sep};").unwrap();
            }
            writeln!(out, " {};", self.print(arg)?).unwrap();
        }
        writeln!(out, " {end};").unwrap();
        Ok(())
    }

    pub(super) fn range_args(&self, args: &[View], ty: Ty) -> ResultC<[String; 3]> {
        let number = |i| self.as_int(&View::new(Ty::WORD, format!("INT64_C({i})")), ty);
        let arg = |i: usize| {
            self.each(&args[i], |x| match x.ty {
                Ty::FLOAT | Ty::NONE | Ty::TEXT | Ty::BYTES => Ok(format!(
                    "(fail(\"TypeError\",\"expected an integer index\"),({}){{0}})",
                    t(ty)
                )),
                _ => self.as_int(x, ty),
            })
        };
        match args.len() {
            1 => Ok([number(0)?, arg(0)?, number(1)?]),
            2 => Ok([arg(0)?, arg(1)?, number(1)?]),
            3 => Ok([arg(0)?, arg(1)?, arg(2)?]),
            _ => Err("invalid range arguments".into()),
        }
    }

    pub(super) fn native(
        &self,
        b: Builtin,
        args: &[View],
        keys: &[Symbol],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        use Builtin::*;
        let ty = dst.ty;
        if let Err(message) = b.bind_consumer(self.p.program, args.len(), keys) {
            writeln!(out, " fail(\"TypeError\",{});", quoted(&message)).unwrap();
            return Ok(format!("({}){{0}}", t(ty)));
        }
        if b == Complex {
            let [real, imag] = imre_ir::native::COMPLEX.bind(self.p.program, args, keys)?;
            if let Some(x) = real
                && x.ty == Ty::COMPLEX
                && imag.is_none()
            {
                return Ok(x.code.clone());
            }
            let scalar =
                |arg: Option<&View>| arg.map_or_else(|| Ok("0.0".into()), |x| self.as_float(x));
            return Ok(format!("cx({},{})", scalar(real)?, scalar(imag)?));
        }
        if b == Sorted {
            let value = self.construct(&args[..1], dst, out)?;
            if value != dst.code {
                writeln!(out, " {}={value};", dst.code).unwrap();
            }
            self.sort(dst, &args[1..], keys, out)?;
            return Ok(dst.code.clone());
        }
        if b == Compile {
            let [
                Some(source),
                Some(filename),
                Some(mode),
                Some(flags),
                _,
                _,
                minor,
            ] = imre_ir::native::COMPILE.bind(self.p.program, args, keys)?
            else {
                return Err("missing validated compile arguments".into());
            };
            if [source, filename, mode].iter().any(|x| x.ty != Ty::TEXT)
                || !matches!(
                    self.layout(ty),
                    Layout::Handle(imre_ir::native::Handle::Node(_))
                )
            {
                return Err("invalid syntax ABI".into());
            }
            let minor = minor
                .map(|x| self.as_index(x))
                .transpose()?
                .unwrap_or_else(|| "-1".into());
            return Ok(format!(
                "im_parse({},{},{},{},{minor})",
                source.code,
                filename.code,
                mode.code,
                self.as_index(flags)?
            ));
        }
        if !keys.is_empty() && b != Print {
            return Err(format!("no keyword binding for {b:?}"));
        }
        let word = |s: String| self.convert(&View::new(Ty::WORD, s), ty);
        Ok(match (b, args) {
            (GetAttr | HasAttr, [x,key,..])=> self.each(x,|node|self.syntax_lookup(b,node,key,args.get(2),ty))?,
            (Type, [x]) => self.type_of(x, ty)?,
            (Object, []) if self.p.types.payload(ty).empty() => "0".into(),
            (Object, []) => "fresh_object()".into(),
            (IsInstance | IsSubclass, [x, info]) => self.class_check(x, info, b == IsSubclass)?,
            (Error(k), []) => unwind::error(k, "(text){\"\",0}"),
            (Error(k), [x]) => {
                let mode = if k == ErrorClass::KeyError {
                    Presentation::Repr
                } else {
                    Presentation::Str
                };
                let detail = self.formatted(mode, x)?;
                let error = unwind::error(k, &detail);
                if k == ErrorClass::StopIteration {
                    self.capture_stop(error, x)?
                } else {
                    error
                }
            }
            (Slice, _) => self.slice_value(args, ty)?,
            (Next, [cursor] | [cursor, _]) => {
                let Layout::Iterator { item, .. } = self.layout(cursor.ty) else {
                    return Err("next requires an iterator".into());
                };
                let step = self.step_ty(*item)?;
                let name = format!("step_{}", dst.code);
                writeln!(
                    out,
                    " {} {name}={};",
                    t(step),
                    self.advance_observing(
                        cursor.ty,
                        &cursor.code,
                        if args.len() == 1 { "true" } else { "false" }
                    )
                )
                .unwrap();
                let value = self.demanded_item(&View::new(*item, format!("{name}.item")), ty)?;
                if let Some(fallback) = args.get(1) {
                    format!("({name}.ready?({value}):({}))", self.convert(fallback, ty)?)
                } else {
                    writeln!(out, " if (!{name}.ready) fail(\"StopIteration\",\"\");").unwrap();
                    value
                }
            }
            (Print, _) => {
                self.print_call(args, keys, out)?;
                "0".into()
            }
            (Str, []) => "(text){\"\",0}".into(),
            (Str, [x]) => self.formatted(Presentation::Str, x)?,
            (Repr, [x]) => self.formatted(Presentation::Repr, x)?,
            (Ascii, [x]) => self.formatted(Presentation::Ascii, x)?,
            (Int, []) => word("INT64_C(0)".into())?,
            (Float, []) => "0.0".into(),
            (Bool, []) => "false".into(),
            (Bool, [x]) => self.truth(x)?,
            (Int, [x]) => self.each(x, |x| {
                let s = &x.code;
                Ok(match x.ty {
                    Ty::FLOAT if ty == Ty::INTEGER => format!("int_float({s})"),
                    Ty::FLOAT => format!("trunc64({s})"),
                    Ty::TEXT | Ty::BYTES if ty == Ty::INTEGER => {
                        format!("parse_integer({s},{})", x.ty == Ty::BYTES)
                    }
                    Ty::TEXT | Ty::BYTES => format!("parse_decimal({s},{}).low", x.ty == Ty::BYTES),
                    _ if x.ty.integer() => self.as_int(x, ty)?,
                    _ => {
                        let kind = self.layout(x.ty).exact_kind().ok_or("unknown int input")?;
                        if matches!(kind,imre_analysis::Kind::Record(_)){
                            return Err("record requires an integer conversion protocol".into());
                        }
                        self.class_of(x,|class,_|{
                            let name=class.class_name(self.p.program).ok_or("missing int input class")?;
                            let error=quoted(&format!("int() argument must be a string, a bytes-like object or a real number, not '{name}'"));
                            Ok(format!(r#"(fail("TypeError",{error}),({}){{0}})"#,t(ty)))
                        })?
                    }
                })
            })?,
            (Float, [x]) => self.each(x, |x| match x.ty {
                Ty::TEXT | Ty::BYTES => Ok(format!("parse_float({},{})",x.code,x.ty==Ty::BYTES)),
                _ => self.as_float(x),
            })?,
            (Math(op), _) => self.math(op,args,dst,out)?,
            (Time, []) => "clock_seconds(CLOCK_REALTIME)".into(),
            (PerfCounter | Monotonic, []) => "clock_seconds(CLOCK_MONOTONIC)".into(),
            (Factorial, [x]) => self.each(x, |x| {
                if !x.ty.integer() {
                    if x.ty == Ty::FLOAT {
                        return Ok(format!(
                            "(fail(\"TypeError\",\"expected an integer\"),({}){{0}})",
                            t(ty)
                        ));
                    }
                    return Err("factorial requires an index protocol".into());
                }
                let op = if ty == Ty::INTEGER {
                    "int_factorial"
                } else {
                    "factorial64"
                };
                Ok(format!("{op}({})", self.as_int(x, ty)?))
            })?,
            (Hash, [x]) if x.ty.integer() => {
                if x.ty == Ty::INTEGER {
                    format!("int_hash({})", x.code)
                } else {
                    format!("hash64({})", x.code)
                }
            }
            (Abs,[x]) if x.ty==Ty::COMPLEX=>format!("cx_abs({})",x.code),
            (Pow,[x,y]) if x.ty==Ty::COMPLEX||y.ty==Ty::COMPLEX=>self.binary(Binary::Pow,x,y,ty)?,
            (Abs, [x]) if x.ty == Ty::FLOAT => format!("fabs({})", x.code),
            (Abs, [x]) if x.ty.integer() => {
                if ty == Ty::INTEGER {
                    format!("int_abs({})", self.as_int(x, ty)?)
                } else {
                    format!("abs64({})", self.as_int(x, ty)?)
                }
            }
            (Min | Max, [first, second, rest @ ..]) => {
                let op = if b == Min { Compare::Lt } else { Compare::Gt };
                let s = self.convert(first, ty)?;
                writeln!(out, " {}={s};", dst.code).unwrap();
                for other in std::iter::once(second).chain(rest) {
                    let test = self.compare(op, other, dst)?;
                    writeln!(
                        out,
                        " if ({test}) {}={};",
                        dst.code,
                        self.convert(other, ty)?
                    )
                    .unwrap();
                }
                dst.code.clone()
            }
            (Pow, [x, y]) => self.binary(Binary::Pow, x, y, ty)?,
            (Divmod, [x, y]) => {
                let Layout::Tuple(fields) = self.layout(ty) else {
                    return Err("invalid divmod result".into());
                };
                let div = self.binary(Binary::FloorDiv, x, y, fields[0])?;
                let rem = self.binary(Binary::Rem, x, y, fields[1])?;
                format!("({}){{{div},{rem}}}", t(ty))
            }
            (Seed, []) => "(seed_entropy(),0)".into(),
            (Seed, [x]) if x.ty.integer() => {
                if x.ty == Ty::INTEGER {
                    let s = &x.code;
                    writeln!(out," if ({s}.z) {{ size_t n=0; uint32_t *words=mpz_export(NULL,&n,-1,4,0,0,{s}.z); seed_words(words,n); }} else seed64({s}.w);").unwrap();
                    "0".into()
                } else {
                    format!("(seed64({}),0)", x.code)
                }
            }
            (Random, []) => "uniform01()".into(),
            (RandRange, _) => {
                let [start, stop, step] = self.range_args(args, Ty::WORD)?;
                word(format!("draw_range({start},{stop},{step})"))?
            }
            (Range, _) => {
                let Layout::Range(item) = self.layout(ty) else {
                    return Err("invalid range storage".into());
                };
                let [start, stop, step] = self.range_args(args, *item)?;
                let nz = self.truth(&View::new(*item, step.clone()))?;
                writeln!(
                    out,
                    " if (!({nz})) fail(\"ValueError\",\"range() arg 3 must not be zero\");"
                )
                .unwrap();
                format!("({}){{{start},{stop},{step}}}", t(ty))
            }
            (Len, [x]) => self.each(x, |x| word(self.length(x)?))?,
            (Bytes | List | Set | Dict, _) => self.construct(args, dst, out)?,
            _ => {
                return Err(format!(
                    "unsupported native binding {b:?} with {} arguments",
                    args.len()
                ));
            }
        })
    }
}
