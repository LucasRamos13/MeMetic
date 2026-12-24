//! Text → typed arguments, shared by every front-end.

use memetic_scan::{Compare, Value, ValueType, float_tolerance_for};

pub fn parse_type(s: &str) -> Result<ValueType, String> {
    s.parse()
}

pub fn parse_value(ty: ValueType, s: &str) -> Result<Value, String> {
    ty.parse(s).map_err(|e| e.to_string())
}

/// Parse `op [values]` into a comparison (and float tolerance implied by the
/// typed decimals). `first` restricts to first-scan operations.
///
/// ```text
/// 100 | = 100 | =100 | != 0 | > 5 | < 5 | between 1 100 | unknown
/// inc | dec | inc+ 7 | dec- 3 | changed | unchanged     (next scans)
/// ```
pub fn parse_compare<S: AsRef<str>>(ty: ValueType, args: &[S], first: bool) -> Result<(Compare, Option<f64>), String> {
    let mut words: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    // Accept operators glued to the value: "=5", ">10", "!=0".
    if let Some(&w0) = words.first() {
        for op in ["!=", "==", "=", ">", "<"] {
            if let Some(rest) = w0.strip_prefix(op).filter(|r| !r.is_empty()) {
                words.splice(0..1, [op, rest]);
                break;
            }
        }
    }
    let op = *words.first().ok_or("missing comparison/value")?;
    let v = |i: usize| parse_value(ty, words.get(i).ok_or("missing value")?);
    let tol = |i: usize| words.get(i).filter(|_| ty.is_float()).map(|s| float_tolerance_for(s));
    let cmp = match op {
        "=" | "==" | "exact" => return Ok((Compare::Exact(v(1)?), tol(1))),
        "!=" | "<>" => Compare::NotEqual(v(1)?),
        ">" => Compare::Greater(v(1)?),
        "<" => Compare::Less(v(1)?),
        "between" | "range" => Compare::Between(v(1)?, v(2)?),
        "unknown" | "?" if first => Compare::Unknown,
        "inc" | "increased" | "+" if !first && words.len() == 1 => Compare::Increased,
        "dec" | "decreased" | "-" if !first && words.len() == 1 => Compare::Decreased,
        "inc+" | "+" | "incby" if !first => return Ok((Compare::IncreasedBy(v(1)?), tol(1))),
        "dec-" | "-" | "decby" if !first => return Ok((Compare::DecreasedBy(v(1)?), tol(1))),
        "changed" | "c" if !first => Compare::Changed,
        "unchanged" | "u" | "same" if !first => Compare::Unchanged,
        // Bare value: exact.
        _ => return Ok((Compare::Exact(v(0)?), tol(0))),
    };
    Ok((cmp, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(ty: ValueType, s: &str, first: bool) -> Compare {
        let w: Vec<&str> = s.split_whitespace().collect();
        parse_compare(ty, &w, first).unwrap().0
    }

    #[test]
    fn parses_compares() {
        use ValueType::*;
        assert_eq!(p(I32, "100", true), Compare::Exact(Value::I32(100)));
        assert_eq!(p(I32, "= 100", true), Compare::Exact(Value::I32(100)));
        assert_eq!(p(I32, "=100", true), Compare::Exact(Value::I32(100)));
        assert_eq!(p(I32, ">5", false), Compare::Greater(Value::I32(5)));
        assert_eq!(p(I32, "-5", true), Compare::Exact(Value::I32(-5)));
        assert_eq!(p(I32, "between 1 100", true), Compare::Between(Value::I32(1), Value::I32(100)));
        assert_eq!(p(I32, "unknown", true), Compare::Unknown);
        assert_eq!(p(I32, "inc", false), Compare::Increased);
        assert_eq!(p(I32, "+", false), Compare::Increased);
        assert_eq!(p(I32, "+ 7", false), Compare::IncreasedBy(Value::I32(7)));
        assert_eq!(p(I32, "dec- 3", false), Compare::DecreasedBy(Value::I32(3)));
        assert_eq!(p(I32, "unchanged", false), Compare::Unchanged);
        assert!(parse_compare(I32, &["inc"], true).is_err(), "relative ops are not first-scan ops");
        assert!(parse_compare(I32, &["between", "1"], true).is_err());
    }

    #[test]
    fn float_tolerance_follows_typed_decimals() {
        let (_, tol) = parse_compare(ValueType::F32, &["50.5"], true).unwrap();
        assert!((tol.unwrap() - 0.05).abs() < 1e-12);
        let (_, tol) = parse_compare(ValueType::I32, &["5"], true).unwrap();
        assert!(tol.is_none());
    }
}
