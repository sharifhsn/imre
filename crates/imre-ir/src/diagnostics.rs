//! Source locations are cold side data. Index a file on the first reported
//! diagnostic, then scan only the current line to count Unicode scalars.
use crate::{Problem, Program, Source};

pub struct Diagnostics<'a> {
    program: &'a Program,
    lines: Vec<Option<Vec<u32>>>,
}

impl Program {
    pub fn diagnostics(&self) -> Diagnostics<'_> {
        Diagnostics {
            program: self,
            lines: vec![None; self.files.len()],
        }
    }
}

impl Diagnostics<'_> {
    /// Reuse each file's line index across diagnostics and profile maps.
    pub fn position(&mut self, file: crate::File, at: u32) -> Option<(usize, usize)> {
        let source = self.program.files.get(file.index())?;
        let lines = self.lines[file.index()].get_or_insert_with(|| line_starts(source));
        Some(position(source, lines, at))
    }

    pub fn display(&mut self, issue: &Problem) -> String {
        let Some((line, column)) = self.position(issue.file, issue.span.start) else {
            return self.program.display(issue);
        };
        let source = &self.program.files[issue.file.index()];
        format!("{}:{line}:{column}: Imre: {}", source.name, issue.message)
    }
}

fn line_starts(source: &Source) -> Vec<u32> {
    let mut lines = vec![0];
    for (i, &b) in source.text.as_bytes().iter().enumerate() {
        if b == b'\n' {
            lines.push(u32::try_from(i + 1).expect("verified source size"));
        }
    }
    lines
}

fn position(source: &Source, lines: &[u32], byte: u32) -> (usize, usize) {
    let end = source.text.floor_char_boundary(byte as usize);
    let line = lines.partition_point(|&s| s as usize <= end);
    let start = lines[line - 1] as usize;
    (line, source.text[start..end].chars().count() + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{File, Span};
    #[test]
    fn indexed_positions_agree_with_one_shot_diagnostics() {
        let mut p = Program::default();
        for s in ["", "abc", "\n\n", "a\r\nβ𐌀\n🔥\nx", "trailing\n"] {
            p.files.push(Source {
                name: "unit.py".into(),
                text: s.into(),
            });
        }
        let mut diagnostics = p.diagnostics();
        for (i, src) in p.files.iter().enumerate() {
            for b in (0..=src.text.len() + 1).rev() {
                let p0 = Problem::new(File::at(i), Span::new(b as u32, b as u32), "error");
                assert_eq!(diagnostics.display(&p0), p.display(&p0));
            }
        }
    }
}
