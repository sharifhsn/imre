//! Result layouts for homogeneous native statistics inputs. An exact integer
//! mean or variance stays an integer; fractional results use binary64.
use super::*;
use imre_ast::statistics::Statistic;

pub(crate) fn result(op: Statistic, types: &Types, args: &[Expr]) -> Option<Type> {
    use Statistic::*;
    let data = args.first()?;
    let item = types.element(data.ty)?;
    if !(matches!(item, Type::Int | Type::Float)
        || (item == Type::Str && matches!(op, Mode | Multimode)))
    {
        return None;
    }
    Some(match (op, args) {
        (Mode | MedianLow | MedianHigh, [_]) => item,
        (Multimode, [_]) => data.ty,
        (Mean | Median | Variance | PVariance, [_]) if item == Type::Int => Type::ObjectValue,
        (HarmonicMean, [_]) => Type::ObjectValue,
        (Mean | FMean | GeometricMean | Variance | PVariance | Stdev | PStdev | Median, [_]) => {
            Type::Float
        }
        (MedianGrouped, [_, interval]) if interval.ty == Type::Float => Type::Float,
        (Quantiles | QuantilesInclusive, [_, n]) if n.ty == Type::Int => {
            // For a singleton the cuts have the input type. Other successful
            // calls always return floats. Require a fixed list layout.
            if item == Type::Int
                && !matches!(&data.kind, ExprKind::List(v) if v.len() >= 2 && v.iter().all(|e| e.spread_operand().is_none()))
            {
                return None;
            }
            types.list(Type::Float)
        }
        (Correlation | Covariance, [_, y]) if data.ty == y.ty => Type::Float,
        _ => return None,
    })
}

impl Checker<'_> {
    pub(super) fn statistic(
        &mut self,
        call: ast::ExprCall<'_>,
        mut op: Statistic,
    ) -> Result<Expr, String> {
        use Statistic::*;
        let mut args = call
            .arguments()
            .args()
            .iter()
            .map(|operand| self.reduction_operand(operand))
            .collect::<Result<Vec<_>, _>>()?;
        if op == Quantiles && args.len() != 1 {
            return Err(error(
                self.source,
                &call,
                "statistics.quantiles expects one positional sequence",
            ));
        }
        for kw in call.arguments().keywords() {
            match (op, kw.arg().as_ref().map(|a| a.as_str())) {
                (MedianGrouped, Some("interval")) | (Quantiles | QuantilesInclusive, Some("n"))
                    if args.len() == 1 =>
                {
                    args.push(self.expr(kw.value())?);
                }
                (Quantiles, Some("method")) => {
                    op = match kw
                        .value()
                        .as_string_literal_expr()
                        .map(|s| s.value().to_str())
                    {
                        Some("inclusive") => QuantilesInclusive,
                        Some("exclusive") => Quantiles,
                        _ => {
                            return Err(error(
                                self.source,
                                &kw,
                                "quantiles method must be a literal 'inclusive' or 'exclusive'",
                            ));
                        }
                    };
                }
                _ => {
                    return Err(error(
                        self.source,
                        &kw,
                        "unsupported keyword for native statistics call",
                    ));
                }
            }
        }
        if args.len() == 1 {
            match op {
                MedianGrouped => args.push(Expr {
                    ty: Type::Float,
                    kind: ExprKind::Float(1.0),
                }),
                Quantiles | QuantilesInclusive => args.push(Expr {
                    ty: Type::Int,
                    kind: ExprKind::Int("4".into()),
                }),
                _ => (),
            }
        }
        let ty = result(op, self.types, &args).ok_or_else(|| error(self.source, &call, match op {
            Quantiles | QuantilesInclusive => "statistics.quantiles requires float data or at least two literal integer elements, and an integer n",
            Correlation | Covariance => "paired statistics require two matching native integer or float sequences",
            Mode | Multimode => "statistics modes require a list or tuple literal of integers, floats or strings",
            MedianGrouped => "statistics.median_grouped requires integer or float data and an optional float interval",
            _ => "native statistics requires a single list or tuple literal of integers or floats",
        }))?;
        Ok(Expr {
            ty,
            kind: ExprKind::Builtin(Builtin::Statistic(op), args),
        })
    }
}
