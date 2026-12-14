//! Unit conversion, typed: `5 km to mi`, `72 kg to lb`, `100 °F to °C`.
//!
//! The units are ours and the arithmetic is qalc's. qalc's own conversion
//! answers `5 km to kg` with 5 km and `5 km to mi` with 3 mi + 188 yd, and a
//! name it does not know with a number; here both sides must be units of the
//! same quantity, and the answer is one number in the one asked for.
//! Factors are the definitions, exact. No currencies: their rates go stale.

#[derive(Debug, Clone, Copy, PartialEq)]
enum Quantity {
    Length,
    Area,
    Volume,
    Mass,
    Time,
    Speed,
    Data,
    Energy,
    Power,
    Pressure,
    Angle,
    Temperature,
}

struct Unit {
    names: &'static [&'static str],
    quantity: Quantity,
    /// What one is worth in the quantity's base unit (decimals with '.').
    factor: &'static str,
    /// Added after the factor: where a temperature scale starts, in kelvin.
    offset: &'static str,
}

const fn u(names: &'static [&'static str], quantity: Quantity, factor: &'static str) -> Unit {
    Unit { names, quantity, factor, offset: "" }
}

const fn t(names: &'static [&'static str], factor: &'static str, offset: &'static str) -> Unit {
    Unit { names, quantity: Quantity::Temperature, factor, offset }
}

use Quantity::*;
const UNITS: &[Unit] = &[
    u(&["m"], Length, "1"),
    u(&["µm", "um"], Length, "1÷10^6"),
    u(&["mm"], Length, "1÷1000"),
    u(&["cm"], Length, "1÷100"),
    u(&["km"], Length, "1000"),
    u(&["in", "inch", "inches"], Length, "0.0254"),
    u(&["ft", "feet"], Length, "0.3048"),
    u(&["yd"], Length, "0.9144"),
    u(&["mi", "mile", "miles"], Length, "1609.344"),
    u(&["nmi"], Length, "1852"),
    u(&["m²", "m^2", "m2"], Area, "1"),
    u(&["cm²", "cm^2", "cm2"], Area, "1÷10^4"),
    u(&["km²", "km^2", "km2"], Area, "10^6"),
    u(&["ha"], Area, "10^4"),
    u(&["ft²", "ft^2", "ft2"], Area, "0.3048^2"),
    u(&["acre", "acres"], Area, "4046.8564224"),
    u(&["L", "l"], Volume, "1"),
    u(&["mL", "ml"], Volume, "1÷1000"),
    u(&["m³", "m^3", "m3"], Volume, "1000"),
    u(&["cm³", "cm^3", "cm3"], Volume, "1÷1000"),
    u(&["gal"], Volume, "3.785411784"),
    u(&["floz"], Volume, "3.785411784÷128"),
    u(&["g"], Mass, "1"),
    u(&["mg"], Mass, "1÷1000"),
    u(&["kg"], Mass, "1000"),
    u(&["t"], Mass, "10^6"),
    u(&["oz"], Mass, "453.59237÷16"),
    u(&["lb", "lbs"], Mass, "453.59237"),
    u(&["s"], Time, "1"),
    u(&["ms"], Time, "1÷1000"),
    u(&["min"], Time, "60"),
    u(&["h"], Time, "3600"),
    u(&["d", "day", "days"], Time, "86400"),
    u(&["week", "weeks"], Time, "604800"),
    u(&["m/s"], Speed, "1"),
    u(&["km/h", "kmh"], Speed, "1÷3.6"),
    u(&["mph"], Speed, "0.44704"),
    u(&["kn"], Speed, "1852÷3600"),
    u(&["bit"], Data, "1"),
    u(&["B"], Data, "8"),
    u(&["kB"], Data, "8×10^3"),
    u(&["MB"], Data, "8×10^6"),
    u(&["GB"], Data, "8×10^9"),
    u(&["TB"], Data, "8×10^12"),
    u(&["KiB"], Data, "8×2^10"),
    u(&["MiB"], Data, "8×2^20"),
    u(&["GiB"], Data, "8×2^30"),
    u(&["TiB"], Data, "8×2^40"),
    u(&["J"], Energy, "1"),
    u(&["kJ"], Energy, "1000"),
    u(&["cal"], Energy, "4.184"),
    u(&["kcal"], Energy, "4184"),
    u(&["Wh"], Energy, "3600"),
    u(&["kWh"], Energy, "3.6×10^6"),
    u(&["W"], Power, "1"),
    u(&["kW"], Power, "1000"),
    u(&["hp"], Power, "550×0.3048×0.45359237×9.80665"),
    u(&["cv"], Power, "75×9.80665"),
    u(&["Pa"], Pressure, "1"),
    u(&["hPa"], Pressure, "100"),
    u(&["kPa"], Pressure, "1000"),
    u(&["bar"], Pressure, "10^5"),
    u(&["atm"], Pressure, "101325"),
    u(&["psi"], Pressure, "0.45359237×9.80665÷0.0254^2"),
    u(&["rad"], Angle, "1"),
    u(&["deg", "°"], Angle, "π÷180"),
    t(&["K"], "1", "0"),
    t(&["°C", "C"], "1", "273.15"),
    t(&["°F", "F"], "5÷9", "459.67×5÷9"),
];

/// Words between the two units.
const TO: &[&str] = &[" to ", " para ", " em ", "→"];

fn find(name: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|unit| unit.names.contains(&name))
}

/// The amount and the unit `text` ends with: the longest name that follows
/// a number or a closed parenthesis.
fn split(text: &str) -> Option<(&str, &'static Unit)> {
    UNITS
        .iter()
        .flat_map(|unit| unit.names.iter().map(move |name| (*name, unit)))
        .filter_map(|(name, unit)| {
            let amount = text.strip_suffix(name)?.trim_end();
            amount.ends_with(|c: char| c.is_ascii_digit() || ")π!%".contains(c)).then_some((amount, name, unit))
        })
        .max_by_key(|(_, name, _)| name.chars().count())
        .map(|(amount, _, unit)| (amount, unit))
}

/// `amount unit to unit` as plain arithmetic: the amount (still to be
/// checked) and what goes around it. None: not a conversion.
pub struct Conversion<'a> {
    pub amount: &'a str,
    from: &'static Unit,
    to: &'static Unit,
}

pub fn parse(expression: &str) -> Option<Result<Conversion<'_>, String>> {
    let (left, right) = TO.iter().find_map(|word| expression.rsplit_once(word))?;
    let right = right.trim();
    let Some((amount, from)) = split(left.trim()) else {
        return Some(Err("Type a conversion as 5 km to mi".into()));
    };
    let Some(to) = find(right) else { return Some(Err(format!("Unknown unit “{right}”"))) };
    if from.quantity != to.quantity {
        return Some(Err(format!("Can't convert to {right}")));
    }
    Some(Ok(Conversion { amount, from, to }))
}

impl Conversion<'_> {
    /// The arithmetic, with the amount in qalc's words and `point` as the
    /// decimal separator.
    pub fn arithmetic(&self, amount: &str, point: char) -> String {
        let n = |s: &str| s.replace('.', &point.to_string());
        let (from, to) = (n(self.from.factor), n(self.to.factor));
        if self.from.quantity == Quantity::Temperature {
            let (a, b) = (n(self.from.offset), n(self.to.offset));
            return format!("((({amount})×({from})+({a}))−({b}))÷({to})");
        }
        format!("({amount})×({from})÷({to})")
    }
}

/// `km÷h` as typed (the entry turns every / into ÷) back to the unit's name.
pub fn slashes(input: &str) -> String {
    input.replace("km÷h", "km/h").replace("m÷s", "m/s")
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn asked(e: &str) -> String {
        let c = parse(e).expect(e).unwrap_or_else(|error| panic!("{e}: {error}"));
        c.arithmetic(c.amount, ',')
    }

    #[test]
    fn conversions() {
        assert_eq!(asked("5 km to mi"), "(5)×(1000)÷(1609,344)");
        assert_eq!(asked("(1+2)km para m"), "((1+2))×(1000)÷(1)");
        assert_eq!(asked("100 km/h to m/s"), "(100)×(1÷3,6)÷(1)");
        assert_eq!(asked("3 m^2 to ft²"), "(3)×(1)÷(0,3048^2)");
        assert!(parse("5 km").is_none());
        assert!(parse("sin(30)").is_none());
        for bad in ["5 km to kg", "5 foo to mi", "5 km to", "km to mi", "5 to mi", "5 km to foo", "5 xkm to mi"] {
            assert!(parse(&format!("{bad} ")).is_some_and(|c| c.is_err()), "{bad}");
        }
    }

    #[test]
    fn names_are_unique() {
        let mut names: Vec<_> = UNITS.iter().flat_map(|unit| unit.names).collect();
        let all = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), all);
    }
}
