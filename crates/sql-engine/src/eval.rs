use catalog::TableMetadata;
use sqlparser::ast::{BinaryOperator, Expr, UnaryOperator, Value};
use storage_core::{Datum, PgType};

use crate::engine::SqlError;

pub fn datum_to_string(d: &Datum) -> String {
    match d {
        Datum::Null => "NULL".to_string(),
        Datum::Bool(b) => if *b { "t" } else { "f" }.to_string(),
        Datum::Int4(v) => v.to_string(),
        Datum::Int8(v) => v.to_string(),
        Datum::Float8(v) => v.to_string(),
        Datum::Text(s) => s.clone(),
    }
}

pub fn eval_expr(expr: &Expr, table: Option<&TableMetadata>, row: Option<&[Datum]>) -> Result<Datum, SqlError> {
    match expr {
        Expr::Value(val) => eval_value(val),
        Expr::Identifier(ident) => {
            let (Some(tbl), Some(r)) = (table, row) else {
                return Err(SqlError::UndefinedColumn(ident.value.clone()));
            };
            let (idx, _) = tbl
                .find_column(&ident.value)
                .ok_or_else(|| SqlError::UndefinedColumn(ident.value.clone()))?;
            Ok(r[idx].clone())
        }
        Expr::CompoundIdentifier(parts) => {
            let col_name = parts.last().map(|p| p.value.as_str()).unwrap_or("");
            let (Some(tbl), Some(r)) = (table, row) else {
                return Err(SqlError::UndefinedColumn(col_name.to_string()));
            };
            let (idx, _) = tbl
                .find_column(col_name)
                .ok_or_else(|| SqlError::UndefinedColumn(col_name.to_string()))?;
            Ok(r[idx].clone())
        }
        Expr::Nested(inner) => eval_expr(inner, table, row),
        Expr::IsNull(inner) => {
            let v = eval_expr(inner, table, row)?;
            Ok(Datum::Bool(matches!(v, Datum::Null)))
        }
        Expr::IsNotNull(inner) => {
            let v = eval_expr(inner, table, row)?;
            Ok(Datum::Bool(!matches!(v, Datum::Null)))
        }
        Expr::UnaryOp { op, expr } => {
            let v = eval_expr(expr, table, row)?;
            match op {
                UnaryOperator::Not => match v {
                    Datum::Null => Ok(Datum::Null),
                    Datum::Bool(b) => Ok(Datum::Bool(!b)),
                    _ => Err(SqlError::TypeMismatch("expected boolean for NOT".into())),
                },
                UnaryOperator::Minus => match v {
                    Datum::Null => Ok(Datum::Null),
                    Datum::Int4(n) => Ok(Datum::Int4(-n)),
                    Datum::Int8(n) => Ok(Datum::Int8(-n)),
                    Datum::Float8(n) => Ok(Datum::Float8(-n)),
                    _ => Err(SqlError::TypeMismatch("cannot negate non-numeric value".into())),
                },
                UnaryOperator::Plus => Ok(v),
                _ => Err(SqlError::Unsupported(format!("unary operator {op:?}"))),
            }
        }
        Expr::BinaryOp { left, op, right } => {
            let l = eval_expr(left, table, row)?;
            let r = eval_expr(right, table, row)?;
            eval_binary_op(&l, op, &r)
        }
        Expr::Function(func) => {
            let name = func.name.to_string().to_ascii_lowercase();
            match name.as_str() {
                "version" => Ok(Datum::Text(
                    "PostgreSQL 16.0 (pg-storage) on rust".to_string(),
                )),
                "current_database" => Ok(Datum::Text("postgres".to_string())),
                "current_schema" => Ok(Datum::Text("public".to_string())),
                "current_user" | "session_user" => Ok(Datum::Text("postgres".to_string())),
                _ => Err(SqlError::Unsupported(format!("function {name}()"))),
            }
        }
        _ => Err(SqlError::Unsupported(format!("expression {expr}"))),
    }
}

fn eval_value(val: &Value) -> Result<Datum, SqlError> {
    match val {
        Value::Null => Ok(Datum::Null),
        Value::Boolean(b) => Ok(Datum::Bool(*b)),
        Value::Number(s, _) => {
            if let Ok(i) = s.parse::<i32>() {
                Ok(Datum::Int4(i))
            } else if let Ok(i) = s.parse::<i64>() {
                Ok(Datum::Int8(i))
            } else if let Ok(f) = s.parse::<f64>() {
                Ok(Datum::Float8(f))
            } else {
                Err(SqlError::InvalidValue(s.clone()))
            }
        }
        Value::SingleQuotedString(s) | Value::DoubleQuotedString(s) => Ok(Datum::Text(s.clone())),
        _ => Err(SqlError::Unsupported(format!("literal {val}"))),
    }
}

fn eval_binary_op(l: &Datum, op: &BinaryOperator, r: &Datum) -> Result<Datum, SqlError> {
    match op {
        BinaryOperator::And => {
            let lb = match l {
                Datum::Bool(b) => Some(*b),
                Datum::Null => None,
                _ => return Err(SqlError::TypeMismatch("AND requires boolean".into())),
            };
            let rb = match r {
                Datum::Bool(b) => Some(*b),
                Datum::Null => None,
                _ => return Err(SqlError::TypeMismatch("AND requires boolean".into())),
            };
            match (lb, rb) {
                (Some(false), _) | (_, Some(false)) => Ok(Datum::Bool(false)),
                (Some(true), Some(true)) => Ok(Datum::Bool(true)),
                _ => Ok(Datum::Null),
            }
        }
        BinaryOperator::Or => {
            let lb = match l {
                Datum::Bool(b) => Some(*b),
                Datum::Null => None,
                _ => return Err(SqlError::TypeMismatch("OR requires boolean".into())),
            };
            let rb = match r {
                Datum::Bool(b) => Some(*b),
                Datum::Null => None,
                _ => return Err(SqlError::TypeMismatch("OR requires boolean".into())),
            };
            match (lb, rb) {
                (Some(true), _) | (_, Some(true)) => Ok(Datum::Bool(true)),
                (Some(false), Some(false)) => Ok(Datum::Bool(false)),
                _ => Ok(Datum::Null),
            }
        }
        BinaryOperator::Eq
        | BinaryOperator::NotEq
        | BinaryOperator::Lt
        | BinaryOperator::LtEq
        | BinaryOperator::Gt
        | BinaryOperator::GtEq => {
            if matches!(l, Datum::Null) || matches!(r, Datum::Null) {
                return Ok(Datum::Null);
            }
            let ord = compare_datums(l, r)?;
            let res = match op {
                BinaryOperator::Eq => ord == std::cmp::Ordering::Equal,
                BinaryOperator::NotEq => ord != std::cmp::Ordering::Equal,
                BinaryOperator::Lt => ord == std::cmp::Ordering::Less,
                BinaryOperator::LtEq => ord != std::cmp::Ordering::Greater,
                BinaryOperator::Gt => ord == std::cmp::Ordering::Greater,
                BinaryOperator::GtEq => ord != std::cmp::Ordering::Less,
                _ => unreachable!(),
            };
            Ok(Datum::Bool(res))
        }
        BinaryOperator::Plus
        | BinaryOperator::Minus
        | BinaryOperator::Multiply
        | BinaryOperator::Divide => {
            if matches!(l, Datum::Null) || matches!(r, Datum::Null) {
                return Ok(Datum::Null);
            }
            match (l, r) {
                (Datum::Int4(a), Datum::Int4(b)) => match op {
                    BinaryOperator::Plus => Ok(Datum::Int4(a + b)),
                    BinaryOperator::Minus => Ok(Datum::Int4(a - b)),
                    BinaryOperator::Multiply => Ok(Datum::Int4(a * b)),
                    BinaryOperator::Divide => {
                        if *b == 0 {
                            Err(SqlError::DivisionByZero)
                        } else {
                            Ok(Datum::Int4(a / b))
                        }
                    }
                    _ => unreachable!(),
                },
                (Datum::Int8(a), Datum::Int8(b)) => match op {
                    BinaryOperator::Plus => Ok(Datum::Int8(a + b)),
                    BinaryOperator::Minus => Ok(Datum::Int8(a - b)),
                    BinaryOperator::Multiply => Ok(Datum::Int8(a * b)),
                    BinaryOperator::Divide => {
                        if *b == 0 {
                            Err(SqlError::DivisionByZero)
                        } else {
                            Ok(Datum::Int8(a / b))
                        }
                    }
                    _ => unreachable!(),
                },
                (Datum::Float8(a), Datum::Float8(b)) => match op {
                    BinaryOperator::Plus => Ok(Datum::Float8(a + b)),
                    BinaryOperator::Minus => Ok(Datum::Float8(a - b)),
                    BinaryOperator::Multiply => Ok(Datum::Float8(a * b)),
                    BinaryOperator::Divide => {
                        if *b == 0.0 {
                            Err(SqlError::DivisionByZero)
                        } else {
                            Ok(Datum::Float8(a / b))
                        }
                    }
                    _ => unreachable!(),
                },
                _ => Err(SqlError::TypeMismatch("incompatible arithmetic operands".into())),
            }
        }
        _ => Err(SqlError::Unsupported(format!("binary operator {op}"))),
    }
}

pub fn compare_datums(l: &Datum, r: &Datum) -> Result<std::cmp::Ordering, SqlError> {
    match (l, r) {
        (Datum::Null, Datum::Null) => Ok(std::cmp::Ordering::Equal),
        (Datum::Null, _) => Ok(std::cmp::Ordering::Greater),
        (_, Datum::Null) => Ok(std::cmp::Ordering::Less),
        (Datum::Bool(a), Datum::Bool(b)) => Ok(a.cmp(b)),
        (Datum::Int4(a), Datum::Int4(b)) => Ok(a.cmp(b)),
        (Datum::Int8(a), Datum::Int8(b)) => Ok(a.cmp(b)),
        (Datum::Int4(a), Datum::Int8(b)) => Ok((*a as i64).cmp(b)),
        (Datum::Int8(a), Datum::Int4(b)) => Ok(a.cmp(&(*b as i64))),
        (Datum::Float8(a), Datum::Float8(b)) => a
            .partial_cmp(b)
            .ok_or_else(|| SqlError::TypeMismatch("NaN comparison".into())),
        (Datum::Text(a), Datum::Text(b)) => Ok(a.cmp(b)),
        _ => Err(SqlError::TypeMismatch("cannot compare incompatible types".into())),
    }
}

pub fn coerce_datum(datum: Datum, target: PgType) -> Result<Datum, SqlError> {
    match (datum, target) {
        (Datum::Null, _) => Ok(Datum::Null),
        (Datum::Bool(b), PgType::Bool) => Ok(Datum::Bool(b)),
        (Datum::Int4(v), PgType::Int4) => Ok(Datum::Int4(v)),
        (Datum::Int4(v), PgType::Int8) => Ok(Datum::Int8(v as i64)),
        (Datum::Int8(v), PgType::Int8) => Ok(Datum::Int8(v)),
        (Datum::Int8(v), PgType::Int4) => i32::try_from(v)
            .map(Datum::Int4)
            .map_err(|_| SqlError::InvalidValue(v.to_string())),
        (Datum::Int4(v), PgType::Float8) => Ok(Datum::Float8(v as f64)),
        (Datum::Int8(v), PgType::Float8) => Ok(Datum::Float8(v as f64)),
        (Datum::Float8(v), PgType::Float8) => Ok(Datum::Float8(v)),
        (Datum::Text(s), PgType::Text | PgType::Varchar) => Ok(Datum::Text(s)),
        (other, ty) => Err(SqlError::TypeMismatch(format!(
            "cannot coerce {other:?} to {}",
            ty.type_name()
        ))),
    }
}
