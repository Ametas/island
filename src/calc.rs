//! Калькулятор строки поиска.

struct Parser<'a> {
    s: &'a [char],
    i: usize,
    depth: usize,
}

/// Значение и признак «это голый процент»: 200 + 10% = 220.
type Value = Option<(f64, bool)>;

/// Результат, если строка — выражение. Просто числа и слова не считаем.
pub fn eval(s: &str) -> Option<f64> {
    let forced = s.trim_start().starts_with('=');
    let s = s.trim_start().trim_start_matches('=');
    let chars: Vec<char> = s.to_lowercase().chars().filter(|c| !c.is_whitespace() && *c != '\u{a0}').collect();
    let plain = chars.iter().enumerate().all(|(i, c)| c.is_ascii_digit() || ".,".contains(*c) || (i == 0 && *c == '-'));
    if chars.is_empty() || (plain && !forced) || (!forced && !chars.iter().any(|c| c.is_ascii_digit() || *c == 'π')) {
        return None;
    }
    let mut p = Parser { s: &chars, i: 0, depth: 0 };
    let (v, _) = p.sum()?;
    (p.i == chars.len() && v.is_finite()).then_some(v)
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn take(&mut self, set: &str) -> Option<char> {
        let c = self.peek().filter(|c| set.contains(*c))?;
        self.i += 1;
        Some(c)
    }

    fn sum(&mut self) -> Value {
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let (mut v, mut percent) = self.product()?;
        while let Some(op) = self.take("+-−–") {
            let (r, p) = self.product()?;
            let r = if p { v * r } else { r };
            v = if op == '+' { v + r } else { v - r };
            percent = false;
        }
        self.depth -= 1;
        Some((v, percent))
    }

    fn product(&mut self) -> Value {
        let (mut v, mut percent) = self.unary()?;
        loop {
            if let Some(op) = self.take("*×·xх/÷:") {
                let (r, _) = self.unary()?;
                v = if "/÷:".contains(op) { v / r } else { v * r };
            } else if self.peek().is_some_and(|c| c == '(' || c.is_alphabetic() || c == 'π') {
                // 2(3+4) и 2pi
                v *= self.unary()?.0;
            } else {
                return Some((v, percent));
            }
            percent = false;
        }
    }

    fn unary(&mut self) -> Value {
        let mut minus = false;
        while let Some(c) = self.take("+-−–") {
            minus ^= c != '+';
        }
        let (v, p) = self.power()?;
        Some((if minus { -v } else { v }, p))
    }

    fn power(&mut self) -> Value {
        let (base, p) = self.postfix()?;
        if self.take("^").is_none() {
            return Some((base, p));
        }
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let (exp, _) = self.unary()?;
        self.depth -= 1;
        Some((base.powf(exp), false))
    }

    fn postfix(&mut self) -> Value {
        let mut v = self.atom()?;
        let mut percent = false;
        while let Some(c) = self.take("%!²³") {
            percent = c == '%';
            v = match c {
                '%' => v / 100.0,
                '²' => v * v,
                '³' => v * v * v,
                _ if v >= 0.0 && v.fract() == 0.0 && v <= 170.0 => (1..=v as u64).map(|n| n as f64).product(),
                _ => return None,
            };
        }
        Some((v, percent))
    }

    fn atom(&mut self) -> Option<f64> {
        let c = self.peek()?;
        if self.take("(").is_some() {
            let (v, _) = self.sum()?;
            // Последнюю скобку можно не дописывать: результат виден сразу.
            if self.take(")").is_none() && self.i < self.s.len() {
                return None;
            }
            return Some(v);
        }
        if self.take("√").is_some() {
            return Some(self.power()?.0.sqrt());
        }
        if self.take("π").is_some() {
            return Some(std::f64::consts::PI);
        }
        if c.is_ascii_digit() || ".,".contains(c) {
            return self.number();
        }
        let start = self.i;
        // `x` и `х` — умножение, поэтому в именах функций их нет, кроме exp.
        while self.peek().is_some_and(char::is_alphabetic) {
            self.i += 1;
        }
        let name: String = self.s[start..self.i].iter().collect();
        match name.as_str() {
            "pi" | "пи" => return Some(std::f64::consts::PI),
            "e" | "е" => return Some(std::f64::consts::E),
            _ => {}
        }
        let f: fn(f64) -> f64 = match name.as_str() {
            "sqrt" | "корень" => f64::sqrt,
            "sin" => f64::sin,
            "cos" => f64::cos,
            "tan" | "tg" => f64::tan,
            "ln" => f64::ln,
            "log" | "lg" => f64::log10,
            "exp" => f64::exp,
            "abs" => f64::abs,
            "round" => f64::round,
            "floor" => f64::floor,
            "ceil" => f64::ceil,
            _ => return None,
        };
        self.depth += 1;
        if self.depth > 64 {
            return None;
        }
        let v = f(self.power()?.0);
        self.depth -= 1;
        Some(v)
    }

    fn number(&mut self) -> Option<f64> {
        let mut s = String::new();
        while let Some(c) = self.peek().filter(|c| c.is_ascii_digit() || ".,".contains(*c)) {
            s.push(if c == ',' { '.' } else { c });
            self.i += 1;
        }
        // 2e3, 1e-5
        if self.peek() == Some('e') {
            let sign = self.s.get(self.i + 1).is_some_and(|c| "+-".contains(*c)) as usize;
            if self.s.get(self.i + 1 + sign).is_some_and(char::is_ascii_digit) {
                s.push('e');
                self.i += 1;
                while let Some(c) = self.peek().filter(|c| c.is_ascii_digit() || (s.ends_with('e') && "+-".contains(*c))) {
                    s.push(c);
                    self.i += 1;
                }
            }
        }
        // «192.168.1.1» и «1.2.3» числами не станут.
        s.parse().ok()
    }
}

/// Число с 12 значащими цифрами и запятой.
pub fn format(v: f64) -> String {
    // Сразу после округления: 0,1 + 0,2 — это 0,3.
    if v.abs() >= 1e15 || (v != 0.0 && v.abs() < 1e-9) {
        let s = format!("{v:.9e}");
        let (m, e) = s.split_once('e').unwrap();
        return format!("{}e{e}", m.trim_end_matches('0').trim_end_matches('.')).replace('.', ",");
    }
    let whole = if v == 0.0 { 1 } else { v.abs().log10().floor() as i32 + 1 };
    let s = format!("{v:.*}", (12 - whole).clamp(0, 12) as usize);
    let s = if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.') } else { &s };
    (if s == "-0" { "0" } else { s }).replace('.', ",")
}

/// То же с пробелами между тысячами — для показа.
pub fn pretty(v: f64) -> String {
    let s = format(v);
    if s.contains('e') {
        return s;
    }
    let (sign, s) = s.strip_prefix('-').map_or(("", s.as_str()), |s| ("−", s));
    let (whole, rest) = s.find(',').map_or((s, ""), |i| s.split_at(i));
    let mut out = String::from(sign);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates() {
        for (s, want) in [
            ("2+2*2", "6"),
            ("(2+2)*2", "8"),
            ("0,1+0.2", "0,3"),
            ("10/4", "2,5"),
            ("-2^2", "-4"),
            ("2^3^2", "512"),
            ("200+10%", "220"),
            ("200-10%", "180"),
            ("50*20%", "10"),
            ("1 000 * 3", "3000"),
            ("5х4", "20"),
            ("sqrt(16)+корень 9", "7"),
            ("2(3+4", "14"),
            ("5!", "120"),
            ("2pi", "6,28318530718"),
            ("1e3+1", "1001"),
            ("=5", "5"),
            ("1/3", "0,333333333333"),
            ("2^100", "1,2676506e30"),
        ] {
            assert_eq!(eval(s).map(format).as_deref(), Some(want), "{s}");
        }
    }

    #[test]
    fn ignores_ordinary_queries() {
        for s in ["", "5", "-5", "3,14", "погода", "c++", "192.168.1.1", "1/0", "rust 2021", "e", "2+", "(", "()", "github.com"] {
            assert_eq!(eval(s), None, "{s}");
        }
        assert_eq!(eval(&"(".repeat(5000)), None);
        assert_eq!(eval(&format!("1{}", "^2".repeat(5000))), None);
        assert_eq!(eval(&format!("{}1", "sin".repeat(5000))), None);
    }

    #[test]
    fn groups_thousands() {
        assert_eq!(pretty(1234567.5), "1\u{a0}234\u{a0}567,5");
        assert_eq!(pretty(-999.0), "−999");
        assert_eq!(pretty(0.0), "0");
    }
}
