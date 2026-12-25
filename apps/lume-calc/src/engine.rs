//! The calculation side: GNOME Calculator's settings, qalc through the COSMIC
//! community calculator's wrapper (cosmic-ext-calculator, our fork as a
//! library), and the history kept between runs.

use std::path::PathBuf;
use std::process::Command;

use cosmic_ext_calculator::app::operations::{Calculator, QalcOptions, parse_output};
use serde::{Deserialize, Serialize};

use crate::units;

/// What GNOME Calculator is set to (org.gnome.calculator),
/// read once at start; GNOME's defaults where a key cannot be read.
#[derive(Debug, Clone)]
pub struct Prefs {
    /// `accuracy`: digits after the decimal separator (9).
    pub decimals: u32,
    /// `angle-units` = 'degrees'.
    pub degrees: bool,
    /// `show-thousands`.
    pub grouping: bool,
    /// `button-mode` = 'advanced' (anything but 'basic' opens advanced).
    pub advanced: bool,
    /// The locale's decimal separator is a comma (LC_NUMERIC), as GNOME's.
    pub decimal_comma: bool,
}

fn gsetting(key: &str) -> Option<String> {
    let out = Command::new("gsettings").args(["get", "org.gnome.calculator", key]).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().trim_matches('\'').to_string())
}

fn decimal_comma() -> bool {
    Command::new("locale")
        .args(["-ck", "decimal_point"])
        .output()
        .ok()
        .is_some_and(|o| String::from_utf8_lossy(&o.stdout).contains("decimal_point=\",\""))
}

impl Prefs {
    pub fn read() -> Prefs {
        Prefs {
            decimals: gsetting("accuracy").and_then(|v| v.parse().ok()).unwrap_or(9).min(30),
            degrees: gsetting("angle-units").is_none_or(|v| v == "degrees"),
            grouping: gsetting("show-thousands").is_some_and(|v| v == "true"),
            advanced: gsetting("button-mode").is_some_and(|v| v != "basic"),
            decimal_comma: decimal_comma(),
        }
    }

    pub fn qalc(&self) -> QalcOptions {
        QalcOptions {
            max_decimals: self.decimals,
            angle_degrees: Some(self.degrees),
            digit_grouping: Some(self.grouping),
            units: Some(false),
        }
    }

    /// The decimal separator shown and typed.
    pub fn point(&self) -> char {
        if self.decimal_comma { ',' } else { '.' }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Value(Answer),
    Error(String),
}

/// A result as shown (rounded to the decimals asked for) and as qalc knows
/// it (a fraction, or 50 digits): going on from a result uses the latter, so
/// 1÷3 then ×3 is 1 and not 0.999999999.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub shown: String,
    pub exact: String,
}

impl Answer {
    /// The other sign, on what is shown and on the exact value alike. None
    /// where there is none to give: 0, and a complex number.
    pub fn negated(&self) -> Option<Answer> {
        let digits = self.shown.trim_start_matches('−');
        if number_start(digits) != Some(0) || !digits.contains(|c: char| ('1'..='9').contains(&c)) {
            return None;
        }
        let shown = if digits.len() < self.shown.len() { digits.to_string() } else { format!("−{digits}") };
        // Back again, it is what it was.
        let inner = self.exact.strip_prefix("−(").and_then(|e| e.strip_suffix(')')).filter(|e| balanced(e));
        let exact = inner.map_or_else(|| format!("−({})", self.exact), str::to_string);
        Some(Answer { shown, exact })
    }
}

/// No parenthesis in `s` closes one that is not opened in it.
fn balanced(s: &str) -> bool {
    let mut depth = 0i32;
    s.chars().all(|c| {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        depth >= 0
    }) && depth == 0
}

/// Where the number `s` ends with starts, its exponent (1E−12) and qalc's
/// digit groups included.
fn number_start(s: &str) -> Option<usize> {
    let digits = |s: &str| s.trim_end_matches(|c: char| c.is_ascii_digit() || ".,\u{2009}".contains(c)).len();
    let start = digits(s);
    if start == s.len() {
        return None;
    }
    let power = s[..start].trim_end_matches(['−', '+']);
    let mantissa = power.strip_suffix(['E', 'e']).filter(|m| m.ends_with(|c: char| c.is_ascii_digit()));
    Some(mantissa.map_or(start, digits))
}

/// What ± makes of an expression: the number at its end with the other sign.
pub fn toggle_sign(expression: &str) -> String {
    let Some(at) = number_start(expression) else { return expression.to_string() };
    let (before, number) = expression.split_at(at);
    if let Some(rest) = before.strip_suffix('−') {
        let left = rest.trim_end();
        // A sign, not a subtraction: nothing to take from on its left.
        if left.is_empty() || left.ends_with(['+', '−', '×', '÷', '^', '(', '√']) || left.ends_with("mod") {
            return format!("{rest}{number}");
        }
    }
    format!("{before}−{number}")
}

const MALFORMED: &str = "Malformed expression";
const FAILED: &str = "Can't calculate this";
/// qalc gives up after this long (a huge factorial).
const MAX_MS: &str = "5000";

/// The names understood. qalc reads any other as something of its own or as
/// 0, a wrong answer with no error.
const NAMES: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "sinh", "cosh", "tanh", "asinh", "acosh", "atanh", "ln", "log",
    "log10", "log2", "sqrt", "cbrt", "abs", "exp", "floor", "ceil", "round", "mod", "gcd", "lcm", "pi", "π", "e", "E",
    "i",
];

/// Checks what was typed and puts it in qalc's words (`log` is base 10, as
/// in GNOME; qalc's is the natural one).
fn prepare(expression: &str) -> Result<String, String> {
    let chars: Vec<char> = expression.chars().filter(|c| !c.is_whitespace()).collect();
    let binary = |c: char| "+−×÷^".contains(c);
    let (Some(&first), Some(&last)) = (chars.first(), chars.last()) else { return Err(MALFORMED.into()) };
    if "×÷^%!)".contains(first) || binary(last) || "(√".contains(last) {
        return Err(MALFORMED.into());
    }
    // Two operators in a row; only a sign can follow one.
    if chars.windows(2).any(|w| (binary(w[0]) || "(√".contains(w[0])) && "×÷^%!)".contains(w[1])) {
        return Err(MALFORMED.into());
    }
    let mut depth = 0i32;
    for c in &chars {
        depth += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        if depth < 0 {
            return Err(MALFORMED.into());
        }
    }

    let source: Vec<char> = expression.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < source.len() {
        let start = i;
        let c = source[i];
        if c == 'π' {
            out.push(c);
            i += 1;
        } else if c.is_ascii_digit() || c == '.' || c == ',' {
            while i < source.len() && (source[i].is_ascii_digit() || source[i] == '.' || source[i] == ',') {
                i += 1;
            }
            let number: String = source[start..i].iter().collect();
            // 1.234,56: no guess at which one is the decimal separator.
            if number.chars().filter(|c| !c.is_ascii_digit()).count() > 1 || number.len() == 1 && !c.is_ascii_digit() {
                return Err(MALFORMED.into());
            }
            out.push_str(&number);
        } else if c.is_alphabetic() {
            while i < source.len() && source[i] != 'π' && (source[i].is_alphabetic() || source[i].is_ascii_digit()) {
                i += 1;
            }
            let word: String = source[start..i].iter().collect();
            // 2E3 and 2e3: the exponent of a number, digits included.
            let exponent = start > 0
                && source[start - 1].is_ascii_digit()
                && word.strip_prefix(['e', 'E']).is_some_and(|d| d.chars().all(|c| c.is_ascii_digit()));
            if exponent || NAMES.contains(&word.as_str()) {
                out.push_str(if word == "log" { "log10" } else { &word });
            } else {
                return Err(format!("Unknown name “{word}”"));
            }
        } else if c.is_whitespace() || "+−×÷^%!()√²³".contains(c) {
            out.push(c);
            i += 1;
        } else {
            return Err(MALFORMED.into());
        }
    }
    Ok(out)
}

/// `expression` typed after `last` with its exact value in place, when it
/// goes on from it with an operator.
fn chained(expression: &str, last: Option<&Answer>) -> Option<(String, String)> {
    let last = last?;
    let tail = expression.strip_prefix(last.shown.as_str())?;
    if tail.is_empty() {
        // Alone: the amount of a conversion.
        return Some((last.exact.clone(), String::new()));
    }
    let rest = tail.trim_start();
    (rest.starts_with(['+', '−', '×', '÷', '%', '^', '!']) || rest.starts_with("mod"))
        .then(|| (last.exact.clone(), tail.to_string()))
}

/// A result qalc could compute: a plain (maybe complex) number. Anything
/// else is qalc echoing what it could not reduce (`1 / 0`, `x + 1`).
fn is_number(s: &str) -> bool {
    s.chars().any(|c| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_digit() || " .,−-+Ei\u{2009}".contains(c))
}

fn run(expression: &str, exact: bool, options: &QalcOptions, prefs: &Prefs, extra: &[&str]) -> Result<String, String> {
    let mut calc = Calculator::new();
    calc.decimal_comma = prefs.decimal_comma;
    let mut command = calc.qalc_command_with(exact, options);
    command.args(["-m", MAX_MS]).args(extra).arg(expression);
    match command.output() {
        Ok(out) if out.status.success() => Ok(parse_output(out.stdout)),
        Ok(_) => Err(FAILED.into()),
        Err(_) => Err("qalc is missing (package libqalculate)".into()),
    }
}

/// 2,000000000 (a root squared, rounded) is 2: no zeros at the end of the
/// decimals (GNOME's show-zeroes off). Each number of a complex one, too.
fn trim_zeros(value: &str) -> String {
    let mut out = String::new();
    // Where the decimals of the number being copied start.
    let mut point = None;
    for c in value.chars().chain(['\0']) {
        if c == '.' || c == ',' {
            point = Some(out.len());
        } else if !c.is_ascii_digit()
            && let Some(at) = point.take()
        {
            let kept = out.trim_end_matches('0').len().max(at + 1);
            out.truncate(if kept == at + 1 { at } else { kept });
        }
        out.push(c);
    }
    out.pop();
    out
}

/// Evaluates `expression` with qalc (blocking: run it off the UI thread).
/// `last` is the result on screen when it was started from.
pub fn evaluate(expression: &str, last: Option<&Answer>, prefs: &Prefs) -> Outcome {
    match try_evaluate(expression, last, prefs) {
        Ok(answer) => Outcome::Value(answer),
        Err(error) => Outcome::Error(error),
    }
}

fn try_evaluate(expression: &str, last: Option<&Answer>, prefs: &Prefs) -> Result<Answer, String> {
    if let Some(conversion) = units::parse(expression) {
        let conversion = conversion?;
        let amount = in_place(conversion.amount, last)?;
        return compute(&conversion.arithmetic(&amount, prefs.point()), prefs);
    }
    compute(&in_place(expression, last)?, prefs)
}

/// The expression checked and in qalc's words, the last result exact in it.
fn in_place(expression: &str, last: Option<&Answer>) -> Result<String, String> {
    let typed = prepare(expression)?;
    Ok(match chained(expression, last) {
        // A stand-in for the result, so the tail is checked as typed.
        Some((exact, tail)) => {
            let tail = prepare(&format!("1{tail}"))?;
            format!("({exact}){}", &tail[1..])
        }
        None => typed,
    })
}

fn compute(asked: &str, prefs: &Prefs) -> Result<Answer, String> {
    let options = prefs.qalc();
    let mut shown = run(asked, false, &options, prefs, &[])?;
    if shown.contains(['.', ',']) && shown.chars().all(|c| "0.,−-".contains(c)) {
        // Too small for the decimals asked for: 1E−12, not 0.000000000.
        shown = run(asked, false, &options, prefs, &["-set", "maxdeci off", "-set", "precision 10"])?;
    }
    let shown = trim_zeros(&shown);
    if !is_number(&shown) {
        return Err(FAILED.into());
    }
    let exact = run(asked, true, &options, prefs, &[]).ok().filter(|e| e.chars().any(|c| c.is_ascii_digit()));
    Ok(Answer { exact: exact.unwrap_or_else(|| shown.clone()), shown })
}

/// One line of the history tape: what was typed and what it gave.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Entry {
    pub expression: String,
    pub result: String,
    /// The unrounded result (Answer::exact).
    #[serde(default)]
    pub exact: String,
}

/// GNOME keeps a tape too (history-tape); ours is a file in the state dir.
pub const HISTORY_MAX: usize = 100;

fn history_path() -> PathBuf {
    if cfg!(test) {
        // Not the one of who runs the tests.
        return std::env::temp_dir().join(format!("lume-calc-test-{}/history.json", std::process::id()));
    }
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    state.join("lume-calc/history.json")
}

pub fn load_history() -> Vec<Entry> {
    std::fs::read_to_string(history_path()).ok().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or_default()
}

pub fn save_history(history: &[Entry]) {
    let path = history_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if let Ok(raw) = serde_json::to_string(history)
        && std::fs::write(&tmp, raw).is_ok()
    {
        let _ = std::fs::rename(&tmp, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zeros_at_the_end() {
        for (value, want) in [
            ("2,000000000", "2"),
            ("0,500", "0,5"),
            ("100", "100"),
            ("1,50E−20", "1,5E−20"),
            ("1,10 + 2,00i", "1,1 + 2i"),
            ("−3", "−3"),
        ] {
            assert_eq!(trim_zeros(value), want);
        }
    }

    #[test]
    fn rejected_before_qalc() {
        for bad in ["", "3+", "×3", "5×÷2", "foo", "2xsin(1)", "1,234,56", "1.234,56", ",", "(", "1+2)", "√", "@x", "5 m"] {
            assert!(prepare(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn in_qalcs_words() {
        assert_eq!(prepare("log(100)").unwrap(), "log10(100)");
        assert_eq!(prepare("log10(100)+log2(8)").unwrap(), "log10(100)+log2(8)");
        for same in ["2π", "πsin(30)", "5!", "50%×200", "2×−3", "1,5E−21", "2E3", "2e", "−5+3", "√(16)", "7 mod 3"] {
            assert_eq!(prepare(same).unwrap(), same);
        }
    }

    #[test]
    fn goes_on_from_the_exact_result() {
        let last = Answer { shown: "0,333333333".into(), exact: "1/3".into() };
        assert_eq!(chained("0,333333333×3", Some(&last)), Some(("1/3".into(), "×3".into())));
        assert_eq!(chained("0,3333333334", Some(&last)), None);
        assert_eq!(chained("2×3", Some(&last)), None);
        assert_eq!(chained("0,333333333×3", None), None);
    }

    #[test]
    fn the_sign_of_the_number_being_typed() {
        for (plain, signed) in [
            ("5", "−5"),
            ("0", "−0"),
            ("0,5", "−0,5"),
            ("2×3", "2×−3"),
            ("2−3", "2−−3"),
            ("2^3", "2^−3"),
            ("(4", "(−4"),
            ("√(16", "√(−16"),
            ("17 mod 5", "17 mod −5"),
            ("1E−12", "−1E−12"),
            ("3+2E5", "3+−2E5"),
            // The % is the 5's: what follows takes from it.
            ("5%−3", "5%−−3"),
        ] {
            assert_eq!(toggle_sign(plain), signed);
            assert_eq!(toggle_sign(signed), plain);
        }
        for none in ["", "5+", "sin(30)", "5!", "50%", "π"] {
            assert_eq!(toggle_sign(none), none);
        }
    }

    #[test]
    fn the_sign_of_a_result() {
        let answer = |shown: &str, exact: &str| Answer { shown: shown.into(), exact: exact.into() };
        let third = answer("0,333333333", "1/3");
        let minus = third.negated().unwrap();
        assert_eq!(minus, answer("−0,333333333", "−(1/3)"));
        assert_eq!(minus.negated(), Some(third));
        assert_eq!(in_place("−0,333333333×3", Some(&minus)).unwrap(), "(−(1/3))×3");
        assert_eq!(answer("−2", "-2").negated(), Some(answer("2", "−(-2)")));
        assert_eq!(answer("1E−12", "1/10^12").negated().unwrap().shown, "−1E−12");
        // A sign of its own only on all of it.
        assert_eq!(answer("−1", "−(1)+(0)").negated().unwrap().exact, "−(−(1)+(0))");
        for none in ["0", "3 + 2i"] {
            assert_eq!(answer(none, none).negated(), None);
        }
    }

    /// Against the real qalc; `cargo test` runs where it is not installed.
    #[test]
    #[ignore = "needs qalc"]
    fn answers() {
        let prefs = Prefs { decimals: 9, degrees: true, grouping: false, advanced: false, decimal_comma: true };
        let ask = |e: &str, last: Option<&Answer>| match evaluate(e, last, &prefs) {
            Outcome::Value(a) => a,
            Outcome::Error(error) => panic!("{e}: {error}"),
        };
        for (e, want) in [
            ("0,1+0,2", "0,3"),
            ("sin(30)", "0,5"),
            ("log(100)", "2"),
            ("200+10%", "220"),
            ("1÷10^12", "1E−12"),
            ("−5+3", "−2"),
            ("2^100", "1267650600228229401496703205376"),
            ("5−5", "0"),
            ("7 mod 3", "1"),
            // What ± makes of 17 mod 5 (qalc's has the divisor's sign) and of 5%−3.
            ("17 mod −5", "−3"),
            ("5%−−3", "3,05"),
            // Against qalc's own units: 5 km = 3,1068… mi and so on.
            ("5 km to mi", "3,106855961"),
            ("(1÷3) km to m", "333,333333333"),
            ("100 °F to °C", "37,777777778"),
            ("−40 C to F", "−40"),
            ("2 GB to MiB", "1907,348632813"),
            ("1 acre to m²", "4046,8564224"),
            ("100 km/h to m/s", "27,777777778"),
            ("180 deg to rad", "3,141592654"),
            ("1 hp to W", "745,699871582"),
            ("1 psi to Pa", "6894,757293168"),
        ] {
            assert_eq!(ask(e, None).shown, want, "{e}");
        }
        let third = ask("1÷3", None);
        assert_eq!(third.shown, "0,333333333");
        assert_eq!(ask("0,333333333×3", Some(&third)).shown, "1");
        let root = ask("√(2)", None);
        assert_eq!(ask(&format!("{}^2", root.shown), Some(&root)).shown, "2");
        for bad in ["1÷0", "foo", "9^9^9", "99999999!", "5 km to kg", "foo km to mi"] {
            assert!(matches!(evaluate(bad, None, &prefs), Outcome::Error(_)), "{bad}");
        }
    }

    #[test]
    fn numbers() {
        assert!(is_number("0,333333333"));
        assert!(is_number("−1.5E−21"));
        assert!(is_number("3 + 2i"));
        assert!(!is_number("1 / 0"));
        assert!(!is_number("x + 1"));
        assert!(!is_number(""));
    }
}
