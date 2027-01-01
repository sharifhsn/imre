//! Stable typed roots for syntax used beyond the current visitor.
//!
//! Keep the revision alive beside the ID. A handle for a rewritten node
//! must never be looked up in the original module, even when the row kind
//! and diagnostic range happen to match.
use std::sync::Arc;

use ruff_db::parsed::ParsedModuleRef;
use ruff_python_ast::{self as ast, AstNode, NodeType};
use ruff_text_size::{Ranged, TextRange};
use ty_python_core::ast_node_ref::AstNodeRef;

use crate::modules::SourceModule;

#[derive(Clone)]
pub(crate) enum Syntax<T> {
    Parsed(ParsedModuleRef, AstNodeRef<T>),
    Owned(Arc<ast::Tree<ast::kind::Any>>, ast::AstNodeId<T>),
}

impl<T: NodeType> Syntax<T> {
    pub(crate) fn node(&self) -> T::Borrowed<'_> {
        match self {
            Self::Parsed(parsed, id) => id.node(parsed),
            Self::Owned(tree, id) => tree.ast().view(*id).expect("checked syntax root"),
        }
    }

    pub(crate) fn capture<'a>(module: &SourceModule, node: impl AstNode<'a, Kind = T>) -> Self {
        if std::ptr::eq(node.ast(), module.parsed.ast()) {
            Self::Parsed(
                module.parsed.clone(),
                AstNodeRef::from_view(&module.parsed, node),
            )
        } else {
            Self::copy(node)
        }
    }

    pub(crate) fn copy<'a>(node: impl AstNode<'a, Kind = T>) -> Self {
        let mut builder = ast::Builder::for_rewrite();
        let root = builder.copy_node(node);
        Self::finish(builder, root)
    }

    pub(crate) fn finish(builder: ast::Builder, root: ast::BuildId<T>) -> Self {
        let tree = builder.finish_tree(root);
        let id = tree.root().node_id();
        Self::Owned(
            Arc::new(tree.cast::<ast::kind::Any>().expect("erase root kind")),
            id,
        )
    }

    /// A rewritten class and its methods share one arena. Validate the
    /// owner when extracting the child, before discarding the view.
    pub(crate) fn child<'a, N: AstNode<'a>>(&self, node: N) -> Syntax<N::Kind> {
        assert!(
            std::ptr::eq(self.node().ast(), node.ast()),
            "child belongs to a different syntax tree"
        );
        match self {
            Self::Parsed(parsed, _) => {
                Syntax::Parsed(parsed.clone(), AstNodeRef::from_view(parsed, node))
            }
            Self::Owned(arena, _) => Syntax::Owned(arena.clone(), node.node_id()),
        }
    }
}

impl<T: NodeType> Ranged for Syntax<T> {
    fn range(&self) -> TextRange {
        self.node().range()
    }
}

/// The semantic session can evict a parse and recreate it at a different
/// address. Only key-preserving copies of unchanged syntax can borrow facts
/// from it. Validate the index, kind, spans and contents against the current
/// module. Equality short-circuits on row identity for the ordinary case.
pub(crate) fn source_expression<'a>(
    parsed: &'a ParsedModuleRef,
    expression: ast::Expr<'_>,
) -> Option<ast::Expr<'a>> {
    let row = expression.node_index().as_u32()?;
    let source: ast::Expr<'a> = parsed.ast().row(row)?.cast()?;
    (source == expression).then_some(source)
}

pub(crate) type Expression = Syntax<ast::kind::Expr>;
pub(crate) type ExprId = ast::BuildId<ast::kind::Expr>;
pub(crate) type StmtId = ast::BuildId<ast::kind::Stmt>;

pub(crate) fn ident(
    b: &mut ast::Builder,
    range: TextRange,
    text: &str,
) -> ast::BuildId<ast::kind::Identifier> {
    let id = b.intern_name(text);
    b.add(ast::build::Identifier { range, id })
}

pub(crate) fn name(
    b: &mut ast::Builder,
    range: TextRange,
    text: &str,
    ctx: ast::ExprContext,
) -> ExprId {
    let id = b.intern_name(text);
    b.add(ast::build::ExprName { range, id, ctx }).into()
}

pub(crate) fn load(b: &mut ast::Builder, range: TextRange, text: &str) -> ExprId {
    name(b, range, text, ast::ExprContext::Load)
}

pub(crate) fn assign(
    b: &mut ast::Builder,
    range: TextRange,
    target: ExprId,
    value: ExprId,
) -> StmtId {
    let targets = b.list([target]);
    b.add(ast::build::StmtAssign {
        range,
        targets,
        value,
    })
    .into()
}

/// A declaration in the current module or the result of a specialization.
/// Retain the source lifetime on the common path, and own only the
/// rewritten roots that must survive across checking phases.
#[derive(Clone)]
pub(crate) enum Declaration<'a> {
    Parsed(ast::StmtFunctionDef<'a>),
    Generated(Syntax<ast::kind::StmtFunctionDef>),
}

impl Declaration<'_> {
    pub(crate) fn node(&self) -> ast::StmtFunctionDef<'_> {
        match self {
            Self::Parsed(source) => *source,
            Self::Generated(syntax) => syntax.node(),
        }
    }

    pub(crate) fn void_frame(&mut self, range: TextRange, strip: bool) {
        let mut edit = FunctionEdit::new(self.node());
        if strip {
            edit.decorators = Some(Default::default());
        }
        edit.returns = Some(Some(
            edit.builder
                .add(ast::build::ExprNoneLiteral { range })
                .into(),
        ));
        *self = edit.finish();
    }

    pub(crate) fn rewrite_body(&mut self, pass: &mut dyn ast::Rewriter) {
        let mut edit = FunctionEdit::new(self.node());
        edit.body = Some(
            edit.builder
                .map_list(edit.source.body(), |b, stmt| b.rewrite_node(stmt, pass)),
        );
        *self = edit.finish();
    }
}

impl Ranged for Declaration<'_> {
    fn range(&self) -> TextRange {
        self.node().range()
    }
}

pub(crate) type StmtList = ast::ListId<ast::AstNodeId<ast::kind::Stmt>>;
pub(crate) type ParameterId = ast::BuildId<ast::kind::Parameter>;
pub(crate) type KeywordId = ast::BuildId<ast::kind::Keyword>;

/// Supply just the changed components. Copy original rows only if the
/// component survives. In particular, an edited suite is never copied twice.
pub(crate) struct FunctionEdit<'a> {
    pub(crate) builder: ast::Builder,
    pub(crate) source: ast::StmtFunctionDef<'a>,
    pub(crate) name: Option<ast::BuildId<ast::kind::Identifier>>,
    pub(crate) decorators: Option<ast::ListId<ast::AstNodeId<ast::kind::Decorator>>>,
    pub(crate) parameters: Option<ast::BuildId<ast::kind::Parameters>>,
    pub(crate) returns: Option<Option<ExprId>>,
    pub(crate) body: Option<StmtList>,
}

impl<'a> FunctionEdit<'a> {
    pub(crate) fn new(source: ast::StmtFunctionDef<'a>) -> Self {
        Self {
            builder: ast::Builder::for_rewrite(),
            source,
            name: None,
            decorators: None,
            parameters: None,
            returns: None,
            body: None,
        }
    }

    pub(crate) fn signature(&mut self, items: impl IntoIterator<Item = ParameterId>) {
        let items = self.builder.list(items);
        self.parameters = Some(self.builder.add(ast::build::Parameters {
            range: self.source.parameters().range(),
            items,
        }));
    }

    pub(crate) fn finish<'out>(self) -> Declaration<'out> {
        Declaration::Generated(self.build())
    }
    pub(crate) fn build(self) -> Syntax<ast::kind::StmtFunctionDef> {
        let original = self.source;
        let mut b = self.builder;
        let name = self.name.unwrap_or_else(|| b.copy_node(original.name()));
        let decorator_list = self
            .decorators
            .unwrap_or_else(|| b.copy_nodes(original.decorator_list()));
        let parameters = self
            .parameters
            .unwrap_or_else(|| b.copy_node(original.parameters()));
        let returns = self
            .returns
            .unwrap_or_else(|| original.returns().map(|expr| b.copy_node(expr)));
        let body = self.body.unwrap_or_else(|| b.copy_nodes(original.body()));
        let type_params = original.type_params().map(|params| b.copy_node(params));
        let root = b.add(ast::build::StmtFunctionDef {
            range: original.range(),
            is_async: original.is_async(),
            name,
            decorator_list,
            parameters,
            returns,
            body,
            type_params,
        });
        Syntax::finish(b, root)
    }
}

pub(crate) fn member(
    b: &mut ast::Builder,
    range: TextRange,
    value: ExprId,
    name: &str,
) -> ast::BuildId<ast::kind::ExprAttribute> {
    let attr = ident(b, range, name);
    b.add(ast::build::ExprAttribute {
        range,
        value,
        attr,
        ctx: ast::ExprContext::Load,
    })
}

pub(crate) fn call(
    b: &mut ast::Builder,
    range: TextRange,
    func: ExprId,
    argument_range: TextRange,
    args: impl IntoIterator<Item = ExprId>,
    keywords: impl IntoIterator<Item = KeywordId>,
) -> ast::BuildId<ast::kind::ExprCall> {
    let args = b.list(args);
    let keywords = b.list(keywords);
    let arguments = b.add(ast::build::Arguments {
        range: argument_range,
        args,
        keywords,
    });
    b.add(ast::build::ExprCall {
        range,
        func,
        arguments,
    })
}

/// Materialize only the call being rebound, with an explicit receiver
/// already consumed or a statically empty keyword expansion removed.
pub(crate) fn rebind_call<'a>(
    source: ast::ExprCall<'a>,
    callee: ast::Expr<'a>,
    args: ast::NodeList<'a, ast::kind::Expr>,
    keywords: impl IntoIterator<Item = ast::Keyword<'a>>,
) -> ast::Tree<ast::kind::ExprCall> {
    let mut b = ast::Builder::for_rewrite();
    let func = b.copy_node(callee);
    let args = b.copy_nodes(args);
    let keywords = b.copy_nodes(keywords);
    let arguments = b.add(ast::build::Arguments {
        range: source.arguments().range(),
        args,
        keywords,
    });
    let root = b.add(ast::build::ExprCall {
        range: source.range(),
        func,
        arguments,
    });
    b.finish_tree(root)
}

pub(crate) fn bind_receiver(call: ast::ExprCall<'_>) -> ast::Tree<ast::kind::ExprCall> {
    rebind_call(
        call,
        call.func(),
        call.arguments().args().slice(1..),
        call.arguments().keywords(),
    )
}

pub(crate) fn replace_callee(
    b: &mut ast::Builder,
    call: ast::ExprCall<'_>,
    callee: ast::Expr<'_>,
    pass: &mut dyn ast::Rewriter,
) -> ExprId {
    let func = b.copy_node(callee);
    let arguments = b.rewrite_node(call.arguments(), pass);
    b.add(ast::build::ExprCall {
        range: call.range(),
        func,
        arguments,
    })
    .into()
}

pub(crate) fn index(b: &mut ast::Builder, range: TextRange, index: usize) -> ExprId {
    b.add(ast::build::ExprNumberLiteral {
        range,
        value: ast::Number::Int((index as u64).into()),
    })
    .into()
}

/// Replace a checked occurrence by identity. Equal-looking expressions
/// and multiple generated nodes with the same source range are distinct.
pub(crate) fn replace_in(
    b: &mut ast::Builder,
    stmt: ast::Stmt<'_>,
    target: ast::Expr<'_>,
    new: ExprId,
) -> StmtId {
    struct Replace<'a> {
        target: ast::Expr<'a>,
        replacement: Option<ExprId>,
    }
    impl ast::Rewriter for Replace<'_> {
        fn replace_expr(&mut self, _: &mut ast::Builder, expr: ast::Expr<'_>) -> Option<ExprId> {
            if expr.is_same_node(self.target) {
                self.replacement.take()
            } else {
                None
            }
        }
    }
    let mut pass = Replace {
        target,
        replacement: Some(new),
    };
    let result = b.rewrite_node(stmt, &mut pass);
    assert!(
        pass.replacement.is_none(),
        "selected expression must belong to the input statement"
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::SourceGraph;

    #[test]
    fn capture_keeps_the_revision_and_distinguishes_identical_offsets() {
        let (parsed, renamed) = {
            let graph = SourceGraph::single("print(1)\n").unwrap();
            let module = &graph.modules[graph.entry];
            let first = module.parsed.suite().at(0).as_expr_stmt().unwrap().value();
            let replacement = ruff_python_parser::parse_expression("round(2)").unwrap();
            assert_eq!(first.range(), replacement.expr().range());
            let source = Expression::capture(module, first);
            let renamed = Expression::capture(module, replacement.expr());
            assert!(source.node().is_same_node(first));
            assert!(matches!(renamed, Syntax::Owned(..)));
            (source, renamed)
        };
        let callee = |root: &Expression| {
            let function = root.node().as_call_expr().unwrap().func();
            root.child(function)
        };
        let original = callee(&parsed);
        let changed = callee(&renamed);
        assert!(
            changed
                .node()
                .is_same_node(renamed.node().as_call_expr().unwrap().func())
        );
        drop((parsed, renamed));
        assert_eq!(original.node().as_name_expr().unwrap().id(), "print");
        assert_eq!(changed.node().as_name_expr().unwrap().id(), "round");
    }

    #[test]
    #[should_panic(expected = "child belongs to a different syntax tree")]
    fn typed_ids_cannot_escape_their_tree() {
        let first = ruff_python_parser::parse_expression("obj.value").unwrap();
        let root = Expression::copy(first.expr());
        // Even the original occurrence belongs to a different arena after copying.
        root.child(first.expr().as_attribute_expr().unwrap().value());
    }

    #[test]
    fn receiver_binding_preserves_nested_operands_and_keyword_order() {
        let source = "A.f(obj, k=first(), *values(), z=last())";
        let parsed = ruff_python_parser::parse_expression(source).unwrap();
        let original = parsed.expr().as_call_expr().unwrap();
        let tree = bind_receiver(original);
        let rebound = tree.root();
        assert!(!rebound.is_same_node(original));
        assert_eq!(rebound.range(), original.range());
        assert_eq!(rebound.arguments().range(), original.arguments().range());
        let operands = imre_ast::evaluated_arguments(rebound.arguments())
            .map(|operand| match operand {
                ast::ArgOrKeyword::Arg(expr) => &source[expr.range()],
                ast::ArgOrKeyword::Keyword(kw) => &source[kw.range()],
            })
            .collect::<Vec<_>>();
        assert_eq!(operands, ["*values()", "k=first()", "z=last()"]);
    }
}
