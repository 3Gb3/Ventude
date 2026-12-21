//! Calculadora da busca: `1450 * 5,85`, `2^10`, `raiz(2) * 3`. Um analisador próprio (nada é
//! executado): números, `+ - * / // % ** ^ × ÷`, parênteses, `pi`, `e` e algumas funções. Mesmas regras
//! da versão em Python (`services/calc.py`), inclusive a vírgula decimal.

const FUNCTIONS: [&str; 13] =
    ["sqrt", "raiz", "sin", "sen", "cos", "tan", "tg", "log", "ln", "abs", "round", "floor", "ceil"];
const CONSTANTS: [&str; 2] = ["pi", "e"];

#[derive(Debug, Clone, PartialEq)]
pub struct CalcError(pub &'static str);

type Res = Result<f64, CalcError>;

/// Troca ×, ÷ e ^ e entende vírgula decimal ("5,85", "1.450,85"). Devolve (expressão, usou vírgula?).
pub fn normalize(text: &str) -> (String, bool) {
    let expr = text.trim().replace('×', "*").replace('÷', "/").replace('^', "**");
    let chars: Vec<char> = expr.chars().collect();
    let digit = |i: usize| chars.get(i).is_some_and(|c| c.is_ascii_digit());
    let comma = (1..chars.len()).any(|i| chars[i] == ',' && digit(i - 1) && digit(i + 1));
    if !comma {
        return (expr, false);
    }
    let mut out = String::with_capacity(expr.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == '.' && i > 0 && digit(i - 1) {
            // separador de milhar: ponto seguido de exatamente 3 dígitos e depois não-dígito
            let three = (1..=3).all(|k| digit(i + k));
            if three && !digit(i + 4) {
                continue;
            }
        }
        if c == ',' && i > 0 && digit(i - 1) && digit(i + 1) {
            out.push('.');
            continue;
        }
        out.push(c);
    }
    (out, true)
}

fn allowed(c: char) -> bool {
    c.is_ascii_digit() || c.is_ascii_alphabetic() || c.is_whitespace() || ".,+-*/%^()×÷".contains(c)
}

pub fn looks_like_math(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() || !text.chars().all(allowed) || !text.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    let mut word = String::new();
    let mut words = Vec::new();
    for c in text.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_alphabetic() {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if words.iter().any(|w| {
        let w = w.to_lowercase();
        !FUNCTIONS.contains(&w.as_str()) && !CONSTANTS.contains(&w.as_str())
    }) {
        return false;
    }
    let body = text.trim_start_matches(['+', '-']);
    if body.chars().any(|c| "+-*/%^×÷".contains(c)) {
        return true;
    }
    // função chamada: letras seguidas de "("
    let chars: Vec<char> = body.chars().collect();
    (0..chars.len()).any(|i| {
        chars[i].is_ascii_alphabetic() && {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            chars.get(j) == Some(&'(')
        }
    })
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Name(String),
    Op(&'static str),
    LParen,
    RParen,
    Comma,
}

fn tokenize(expr: &str) -> Result<Vec<Tok>, CalcError> {
    let chars: Vec<char> = expr.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(|d| d.is_ascii_digit())) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            // notação científica: 1e3, 2.5E-4
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    while j < chars.len() && chars[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let text: String = chars[start..i].iter().collect();
            if text.matches('.').count() > 1 {
                return Err(CalcError("Expressão incompleta"));
            }
            out.push(Tok::Num(text.parse().map_err(|_| CalcError("Expressão incompleta"))?));
        } else if c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            out.push(Tok::Name(chars[start..i].iter().collect::<String>().to_lowercase()));
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let tok = match (c, two.as_str()) {
                (_, "**") => Some(Tok::Op("**")),
                (_, "//") => Some(Tok::Op("//")),
                ('+', _) => Some(Tok::Op("+")),
                ('-', _) => Some(Tok::Op("-")),
                ('*', _) => Some(Tok::Op("*")),
                ('/', _) => Some(Tok::Op("/")),
                ('%', _) => Some(Tok::Op("%")),
                ('(', _) => Some(Tok::LParen),
                (')', _) => Some(Tok::RParen),
                (',', _) => Some(Tok::Comma),
                _ => None,
            };
            let tok = tok.ok_or(CalcError("Expressão incompleta"))?;
            i += if matches!(tok, Tok::Op("**") | Tok::Op("//")) { 2 } else { 1 };
            out.push(tok);
        }
    }
    Ok(out)
}

/// Precedência do Python: `+ -` < `* / // %` < unário `+ -` < `**` (associa à direita e liga mais
/// forte que o unário à esquerda: `-2**2 == -4`, `2**-1 == 0.5`).
struct Parser {
    toks: Vec<Tok>,
    pos: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn next(&mut self) -> Option<Tok> {
        let t = self.toks.get(self.pos).cloned();
        self.pos += 1;
        t
    }

    fn expr(&mut self) -> Res {
        let mut left = self.term()?;
        while let Some(Tok::Op(op @ ("+" | "-"))) = self.peek() {
            let op = *op;
            self.pos += 1;
            let right = self.term()?;
            left = if op == "+" { left + right } else { left - right };
        }
        Ok(left)
    }

    fn term(&mut self) -> Res {
        let mut left = self.unary()?;
        while let Some(Tok::Op(op @ ("*" | "/" | "//" | "%"))) = self.peek() {
            let op = *op;
            self.pos += 1;
            let right = self.unary()?;
            left = match op {
                "*" => left * right,
                _ if right == 0.0 => return Err(CalcError("Divisão por zero")),
                "/" => left / right,
                "//" => (left / right).floor(),
                _ => left - right * (left / right).floor(), // % do Python (sinal do divisor)
            };
        }
        Ok(left)
    }

    fn unary(&mut self) -> Res {
        match self.peek() {
            Some(Tok::Op("+")) => {
                self.pos += 1;
                self.unary()
            }
            Some(Tok::Op("-")) => {
                self.pos += 1;
                Ok(-self.unary()?)
            }
            _ => self.power(),
        }
    }

    fn power(&mut self) -> Res {
        let base = self.atom()?;
        if let Some(Tok::Op("**")) = self.peek() {
            self.pos += 1;
            let exp = self.unary()?;
            if exp.abs() > 10_000.0 || (base.abs() > 1.0 && exp.abs() * base.abs().log10() > 300.0) {
                return Err(CalcError("Número grande demais"));
            }
            return Ok(base.powf(exp));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Res {
        match self.next() {
            Some(Tok::Num(n)) => Ok(n),
            Some(Tok::LParen) => {
                let value = self.expr()?;
                match self.next() {
                    Some(Tok::RParen) => Ok(value),
                    _ => Err(CalcError("Expressão incompleta")),
                }
            }
            Some(Tok::Name(name)) => {
                if self.peek() == Some(&Tok::LParen) {
                    self.pos += 1;
                    let mut args = vec![self.expr()?];
                    while self.peek() == Some(&Tok::Comma) {
                        self.pos += 1;
                        args.push(self.expr()?);
                    }
                    if self.next() != Some(Tok::RParen) {
                        return Err(CalcError("Expressão incompleta"));
                    }
                    call(&name, &args)
                } else {
                    match name.as_str() {
                        "pi" => Ok(std::f64::consts::PI),
                        "e" => Ok(std::f64::consts::E),
                        _ => Err(CalcError("Expressão não suportada")),
                    }
                }
            }
            _ => Err(CalcError("Expressão incompleta")),
        }
    }
}

/// `round` do Python: metade para o par.
fn round_half_even(x: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    let y = x * factor;
    let r = y.round();
    let r = if (y - y.trunc()).abs() == 0.5 { 2.0 * (y / 2.0).round() } else { r };
    r / factor
}

fn call(name: &str, args: &[f64]) -> Res {
    if !FUNCTIONS.contains(&name) {
        return Err(CalcError("Função não suportada"));
    }
    let one = |f: fn(f64) -> f64| -> Res {
        if args.len() != 1 {
            return Err(CalcError("Conta inválida"));
        }
        Ok(f(args[0]))
    };
    let value = match name {
        "sqrt" | "raiz" => {
            if args.len() != 1 || args[0] < 0.0 {
                return Err(CalcError("Conta inválida"));
            }
            args[0].sqrt()
        }
        "sin" | "sen" => one(f64::sin)?,
        "cos" => one(f64::cos)?,
        "tan" | "tg" => one(f64::tan)?,
        "log" | "ln" => {
            if args.len() != 1 || args[0] <= 0.0 {
                return Err(CalcError("Conta inválida"));
            }
            if name == "log" { args[0].log10() } else { args[0].ln() }
        }
        "abs" => one(f64::abs)?,
        "floor" => one(f64::floor)?,
        "ceil" => one(f64::ceil)?,
        "round" => match args {
            [x] => round_half_even(*x, 0),
            [x, d] if d.fract() == 0.0 => round_half_even(*x, *d as i32),
            _ => return Err(CalcError("Conta inválida")),
        },
        _ => return Err(CalcError("Função não suportada")),
    };
    Ok(value)
}

pub fn evaluate(text: &str) -> Res {
    let (expr, _) = normalize(text);
    let toks = tokenize(&expr)?;
    if toks.is_empty() {
        return Err(CalcError("Expressão incompleta"));
    }
    let mut parser = Parser { toks, pos: 0 };
    let value = parser.expr()?;
    if parser.pos != parser.toks.len() {
        return Err(CalcError("Expressão incompleta"));
    }
    if !value.is_finite() {
        return Err(CalcError("Resultado inválido"));
    }
    Ok(value)
}

/// Como o `f"{value:.10g}"` do Python (10 algarismos significativos).
pub fn format_g10(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let sci = format!("{value:.9e}");
    let (mantissa, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if !(-4..10).contains(&exp) {
        let mantissa = trim_zeros(mantissa);
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exp.abs());
    }
    let decimals = (9 - exp).max(0) as usize;
    trim_zeros(&format!("{value:.decimals$}")).to_string()
}

fn trim_zeros(text: &str) -> &str {
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { text }
}

pub fn format_result(value: f64, comma: bool) -> String {
    let text = if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format_g10(value)
    };
    if comma { text.replace('.', ",") } else { text }
}

/// Resultado formatado (no mesmo separador decimal digitado) ou `None` se não for conta.
pub fn calculate(text: &str) -> Option<String> {
    if !looks_like_math(text) {
        return None;
    }
    let value = evaluate(text).ok()?;
    Some(format_result(value, normalize(text).1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_answers_as_python() {
        assert_eq!(calculate("1450 * 5,85").as_deref(), Some("8482,5"));
        assert_eq!(calculate("1.450,85 + 1").as_deref(), Some("1451,85"));
        assert_eq!(calculate("2^10").as_deref(), Some("1024"));
        assert_eq!(calculate("raiz(2) * 3").as_deref(), Some("4.242640687"));
        assert_eq!(calculate("-2**2").as_deref(), Some("-4"));
        assert_eq!(calculate("2**-1").as_deref(), Some("0.5"));
        assert_eq!(calculate("7 // 2").as_deref(), Some("3"));
        assert_eq!(calculate("-7 % 3").as_deref(), Some("2"));
        assert_eq!(calculate("round(2.5)").as_deref(), Some("2"));
        assert_eq!(calculate("10 / 3").as_deref(), Some("3.333333333"));
        assert_eq!(calculate("1 / 0"), None);
        assert_eq!(calculate("2 ** 99999"), None);
        assert_eq!(calculate("youtube"), None);
        assert_eq!(calculate("42"), None);
        assert_eq!(calculate("abs(-3)").as_deref(), Some("3"));
        assert_eq!(calculate("1e20 * 10").as_deref(), Some("1e+21"));
        assert_eq!(calculate("0.0001 / 3").as_deref(), Some("3.333333333e-05"));
        assert_eq!(calculate("2 * pi").as_deref(), Some("6.283185307"));
        assert_eq!(calculate("(1 + 2"), None);
    }
}
