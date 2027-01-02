use super::*;
use imre_analysis::{Codec, Endings, FileMethod};

impl Emit<'_> {
    pub(super) fn open_file(
        &self,
        v: Value,
        args: &[View],
        dst: &View,
        out: &mut String,
    ) -> ResultC<String> {
        let site = imre_analysis::Site::new(self.f, v);
        let spec = self
            .p
            .analysis
            .file_open(site)
            .ok_or("missing stream opening policy")?;
        let keys = match self.code().op(v) {
            Op::CallNamed(keys) => self.p.program.keywords[keys.index()].as_slice(),
            _ => &[],
        };
        let [Some(path), ..] = imre_ir::native::OPEN.bind(self.p.program, args, keys)? else {
            return Err("missing file path".into());
        };
        if path.ty != Ty::TEXT {
            return Err("expected text path".into());
        }
        let enc = match spec.codec {
            Codec::Utf8 => "IM_UTF8",
            Codec::Ascii => "IM_ASCII",
            Codec::Latin1 => "IM_LATIN1",
            Codec::Binary => "IM_BINARY",
        };
        let end = match spec.endings {
            Endings::Translate => "IM_TRANSLATE",
            Endings::Universal => "IM_UNIVERSAL",
            Endings::Lf => "IM_LF",
            Endings::Cr => "IM_CR",
            Endings::CrLf => "IM_CRLF",
        };
        let d = &dst.code;
        let id = t(dst.ty);
        writeln!(
            out,
            " {d}=({id})heap(sizeof(*{d})); im_file_open(&{d}->file,{},{},{enc},{end});",
            path.code, spec.access
        )
        .unwrap();
        Ok(d.clone())
    }

    pub(super) fn file_method(
        &self,
        method: FileMethod,
        args: &[View],
        dst: &View,
    ) -> ResultC<String> {
        use FileMethod::*;
        let x = &args[0].code;
        let Layout::Iterator {
            source: Traversal::File(stream),
            item,
            ..
        } = self.layout(args[0].ty)
        else {
            return Err("expected stream receiver".into());
        };
        let file = format!("&({x})->file");
        Ok(match method {
            Enter => format!("(im_stream({file}),({x}))"),
            Exit | Close => format!("im_file_close({file})"),
            Flush => format!("im_file_flush({file})"),
            Readable | Writable => {
                format!("im_file_capable({file},{})", method == Readable)
            }
            Write => {
                if args[1].ty != *item {
                    return Err("incompatible stream data".into());
                }
                self.convert(
                    &View::new(Ty::WORD, format!("im_file_write({file},{})", args[1].code)),
                    dst.ty,
                )?
            }
            Read | ReadLine => {
                let text_line = *stream == imre_analysis::Stream::Text && method == ReadLine;
                let msg = if text_line {
                    "Python int too large to convert to C ssize_t"
                } else {
                    "cannot fit 'int' into an index-sized integer"
                };
                let limit = match args.get(1) {
                    Some(View{ty:Ty::NONE,..}) if text_line=>"(fail(&IM_TypeError,\"'NoneType' object cannot be interpreted as an integer\"),0)".into(),
                    None | Some(View { ty: Ty::NONE, .. }) => "-1".into(),
                    Some(View {
                        ty: Ty::INTEGER,
                        code,
                    }) => format!(
                        "(({code}).z?(fail(&IM_OverflowError,\"{msg}\"),0):({code}).w)"
                    ),
                    Some(v) => self.as_index(v)?,
                };
                format!("im_file_read({file},{limit},{})", method == ReadLine)
            }
        })
    }
}
