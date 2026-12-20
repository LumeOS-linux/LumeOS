//! fzf's matcher, ported so the file search ranks exactly as it did when the
//! shell ran `fzf --filter -i --scheme=path --tiebreak=end,length`.
//!
//! A port of fzf v0.75.0 (github.com/junegunn/fzf, MIT, Junegunn Choi):
//! `parseTerms` and `extendedMatch` (src/pattern.go), `FuzzyMatchV2`,
//! `exactMatchNaive`, `PrefixMatch`, `SuffixMatch`, `EqualMatch` and
//! `calculateScore` (src/algo/algo.go), and the sort key of
//! `buildResultFromBounds` (src/result.go). Fixed to what the launcher uses:
//! case-insensitive, the path scheme's bonuses, and the BACKWARD search the
//! "end" tie-break turns on (of two equally good matches the later one wins).
//!
//! Accents follow fzf too: a term typed without accents matches accented
//! text ("relatorio" finds "Relatório"); a term typed WITH one is literal.

use crate::fzf_normalize::NORMALIZED;

const SCORE_MATCH: i16 = 16;
const SCORE_GAP_START: i16 = -3;
const SCORE_GAP_EXTENSION: i16 = -1;
const BONUS_BOUNDARY: i16 = SCORE_MATCH / 2;
const BONUS_NON_WORD: i16 = SCORE_MATCH / 2;
const BONUS_CAMEL_123: i16 = BONUS_BOUNDARY + SCORE_GAP_EXTENSION;
const BONUS_CONSECUTIVE: i16 = -(SCORE_GAP_START + SCORE_GAP_EXTENSION);
const BONUS_FIRST_CHAR_MULTIPLIER: i16 = 2;
// --scheme=path
const BONUS_BOUNDARY_WHITE: i16 = BONUS_BOUNDARY;
const BONUS_BOUNDARY_DELIMITER: i16 = BONUS_BOUNDARY + 1;
const INITIAL_CLASS: Class = Class::Delimiter;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    White,
    NonWord,
    Delimiter,
    Lower,
    Upper,
    Letter,
    Number,
}

const CLASSES: [Class; 7] = [
    Class::White,
    Class::NonWord,
    Class::Delimiter,
    Class::Lower,
    Class::Upper,
    Class::Letter,
    Class::Number,
];

fn class_of(c: char) -> Class {
    if c.is_ascii() {
        match c {
            'a'..='z' => Class::Lower,
            'A'..='Z' => Class::Upper,
            '0'..='9' => Class::Number,
            ' ' | '\t' | '\n' | '\x0b' | '\x0c' | '\r' => Class::White,
            '/' => Class::Delimiter,
            _ => Class::NonWord,
        }
    } else if c.is_lowercase() {
        Class::Lower
    } else if c.is_uppercase() {
        Class::Upper
    } else if c.is_numeric() {
        Class::Number
    } else if c.is_alphabetic() {
        Class::Letter
    } else if c.is_whitespace() {
        Class::White
    } else {
        Class::NonWord
    }
}

fn bonus_for(prev: Class, class: Class) -> i16 {
    if class >= Class::NonWord {
        match prev {
            Class::White => return BONUS_BOUNDARY_WHITE,
            Class::Delimiter => return BONUS_BOUNDARY_DELIMITER,
            Class::NonWord => return BONUS_BOUNDARY,
            _ => {}
        }
    }
    if (prev == Class::Lower && class == Class::Upper) || (prev != Class::Number && class == Class::Number) {
        return BONUS_CAMEL_123;
    }
    match class {
        Class::NonWord | Class::Delimiter => BONUS_NON_WORD,
        Class::White => BONUS_BOUNDARY_WHITE,
        _ => 0,
    }
}

/// Class of every byte and bonus of every (previous class, class) pair: an
/// ASCII line (nearly all paths) is prepared by two table lookups per byte.
struct Tables {
    class: [u8; 256],
    bonus: [[i16; 7]; 7],
}

fn tables() -> &'static Tables {
    static T: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut class = [Class::NonWord as u8; 256];
        for (b, c) in class.iter_mut().enumerate().take(128) {
            *c = class_of(b as u8 as char) as u8;
        }
        let mut bonus = [[0i16; 7]; 7];
        for p in CLASSES {
            for c in CLASSES {
                bonus[p as usize][c as usize] = bonus_for(p, c);
            }
        }
        Tables { class, bonus }
    })
}

fn lower(c: char) -> char {
    if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// The ASCII letter fzf folds an accented Latin letter to, or the character itself.
fn normalize(c: char) -> char {
    if c.is_ascii() {
        return c;
    }
    match NORMALIZED.binary_search_by_key(&(c as u32), |e| e.0) {
        Ok(i) => NORMALIZED[i].1 as char,
        Err(_) => c,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Fuzzy,
    Exact,
    ExactBoundary,
    Prefix,
    Suffix,
    Equal,
}

struct Term {
    kind: Kind,
    inv: bool,
    /// False for a term typed with an accent: it is matched literally.
    normalize: bool,
    ascii: bool,
    text: Vec<char>,
}

/// A parsed query: every set must match (AND); inside a set, the first term
/// that matches does (OR).
pub struct Query {
    sets: Vec<Vec<Term>>,
    literal_terms: bool,
}

impl Query {
    pub fn parse(q: &str) -> Query {
        let q = q.replace("\\ ", "\t");
        let mut sets: Vec<Vec<Term>> = Vec::new();
        let mut set: Vec<Term> = Vec::new();
        let mut switch_set = false;
        let mut after_bar = false;
        for token in q.split(' ').filter(|t| !t.is_empty()) {
            let lowered = token.replace('\t', " ").to_lowercase();
            let normalize_term = lowered.chars().all(|c| normalize(c) == c);
            let mut text = lowered.as_str();
            let mut kind = Kind::Fuzzy;
            let mut inv = false;
            if !set.is_empty() && !after_bar && text == "|" {
                switch_set = false;
                after_bar = true;
                continue;
            }
            after_bar = false;
            if let Some(rest) = text.strip_prefix('!') {
                inv = true;
                kind = Kind::Exact;
                text = rest;
            }
            if text != "$" {
                if let Some(rest) = text.strip_suffix('$') {
                    kind = Kind::Suffix;
                    text = rest;
                }
            }
            if text.len() > 2 && text.starts_with('\'') && text.ends_with('\'') {
                kind = Kind::ExactBoundary;
                text = &text[1..text.len() - 1];
            } else if let Some(rest) = text.strip_prefix('\'') {
                kind = if !inv { Kind::Exact } else { Kind::Fuzzy };
                text = rest;
            } else if let Some(rest) = text.strip_prefix('^') {
                kind = if kind == Kind::Suffix { Kind::Equal } else { Kind::Prefix };
                text = rest;
            }
            if text.is_empty() {
                continue;
            }
            if switch_set {
                sets.push(std::mem::take(&mut set));
            }
            set.push(Term { kind, inv, normalize: normalize_term, ascii: text.is_ascii(), text: text.chars().collect() });
            switch_set = true;
        }
        if !set.is_empty() {
            sets.push(set);
        }
        let literal_terms = sets.iter().flatten().any(|t| !t.normalize);
        Query { sets, literal_terms }
    }

    /// No term at all: fzf then lets every line through, in input order.
    pub fn is_empty(&self) -> bool {
        self.sets.is_empty()
    }
}

/// The score matrix of one worker thread, two rows at a time.
#[derive(Default)]
struct Matrix {
    h_prev: Vec<i16>,
    h_cur: Vec<i16>,
    c_prev: Vec<i16>,
    c_cur: Vec<i16>,
    first: Vec<usize>,
}

/// Scratch buffers of one worker thread.
#[derive(Default)]
pub struct Slab {
    /// The line lowercased and accent-folded; `raw` is lowercased only (filled
    /// for a line with non-ASCII characters when a term is literal).
    text: Vec<char>,
    raw: Vec<char>,
    bonus: Vec<i16>,
    matrix: Matrix,
}

/// (begin, end, score) of the best fuzzy match of `pat` in `text`.
fn fuzzy_v2(pat: &[char], text: &[char], bonus: &[i16], mx: &mut Matrix) -> Option<(usize, usize, i32)> {
    let m = pat.len();
    let n = text.len();
    if m == 0 {
        return Some((0, 0, 0));
    }
    if m > n {
        return None;
    }
    let Matrix { h_prev, h_cur, c_prev, c_cur, first } = mx;
    h_prev.clear();
    h_prev.resize(n, 0);
    c_prev.clear();
    c_prev.resize(n, 0);
    first.clear();

    // First row, and the first occurrence of each pattern character.
    let (mut max_score, mut max_pos) = (0i16, 0usize);
    let mut pidx = 0usize;
    let mut last_idx = 0usize;
    let pchar0 = pat[0];
    let mut pchar = pat[0];
    let mut prev_h0 = 0i16;
    let mut in_gap = false;
    for off in 0..n {
        let ch = text[off];
        if ch == pchar {
            if pidx < m {
                first.push(off);
                pidx += 1;
                pchar = pat[pidx.min(m - 1)];
            }
            last_idx = off;
        }
        if ch == pchar0 {
            let score = SCORE_MATCH + bonus[off] * BONUS_FIRST_CHAR_MULTIPLIER;
            h_prev[off] = score;
            c_prev[off] = 1;
            // `>=`: backward, the later of two equal matches is kept.
            if m == 1 && score >= max_score {
                max_score = score;
                max_pos = off;
            }
            in_gap = false;
        } else {
            h_prev[off] = (prev_h0 + if in_gap { SCORE_GAP_EXTENSION } else { SCORE_GAP_START }).max(0);
            c_prev[off] = 0;
            in_gap = true;
        }
        prev_h0 = h_prev[off];
    }
    if pidx != m {
        return None;
    }
    if m == 1 {
        return Some((max_pos, max_pos + 1, max_score as i32));
    }

    // The rest of the score matrix, one row per pattern character. Every
    // slice of a row has the same width, so the loop indexes without checks.
    h_cur.clear();
    h_cur.resize(n, 0);
    c_cur.clear();
    c_cur.resize(n, 0);
    for i in 1..m {
        let f = first[i];
        let w = last_idx + 1 - f;
        let pchar = pat[i];
        let last_row = i == m - 1;
        let row_text = &text[f..f + w];
        let row_bonus = &bonus[f..f + w];
        let diag_h = &h_prev[f - 1..f - 1 + w];
        let diag_c = &c_prev[f - 1..f - 1 + w];
        let out_h = &mut h_cur[f..f + w];
        let out_c = &mut c_cur[f..f + w];
        let mut in_gap = false;
        let mut h_left = 0i16;
        for k in 0..w {
            let s2 = h_left + if in_gap { SCORE_GAP_EXTENSION } else { SCORE_GAP_START };
            let mut s1 = 0i16;
            let mut consecutive = 0i16;
            if row_text[k] == pchar {
                s1 = diag_h[k] + SCORE_MATCH;
                let mut b = row_bonus[k];
                consecutive = diag_c[k] + 1;
                if consecutive > 1 {
                    let fb = bonus[f + k + 1 - consecutive as usize];
                    // A boundary stronger than the chunk's start breaks the chunk.
                    if b >= BONUS_BOUNDARY && b > fb {
                        consecutive = 1;
                    } else {
                        b = b.max(BONUS_CONSECUTIVE.max(fb));
                    }
                }
                if s1 + b < s2 {
                    s1 += row_bonus[k];
                    consecutive = 0;
                } else {
                    s1 += b;
                }
            }
            out_c[k] = consecutive;
            in_gap = s1 < s2;
            let score = s1.max(s2).max(0);
            if last_row && score >= max_score {
                max_score = score;
                max_pos = f + k;
            }
            out_h[k] = score;
            h_left = score;
        }
        std::mem::swap(h_prev, h_cur);
        std::mem::swap(c_prev, c_cur);
    }
    Some((first[0], max_pos + 1, max_score as i32))
}

/// Score of `pat` laid over `text[sidx..eidx]` (an exact, prefix or suffix
/// hit). `bonus[i]` is the bonus of matching at `i`, as `rank` prepared it.
fn calculate_score(text: &[char], bonus: &[i16], pat: &[char], sidx: usize, eidx: usize) -> i32 {
    let (mut pidx, mut score, mut in_gap, mut consecutive, mut first_bonus) = (0usize, 0i32, false, 0, 0i16);
    for idx in sidx..eidx {
        if pidx < pat.len() && text[idx] == pat[pidx] {
            score += SCORE_MATCH as i32;
            let mut b = bonus[idx];
            if consecutive == 0 {
                first_bonus = b;
            } else {
                if b >= BONUS_BOUNDARY && b > first_bonus {
                    first_bonus = b;
                }
                b = b.max(first_bonus).max(BONUS_CONSECUTIVE);
            }
            score += if pidx == 0 { (b * BONUS_FIRST_CHAR_MULTIPLIER) as i32 } else { b as i32 };
            in_gap = false;
            consecutive += 1;
            pidx += 1;
        } else {
            score += if in_gap { SCORE_GAP_EXTENSION } else { SCORE_GAP_START } as i32;
            in_gap = true;
            consecutive = 0;
            first_bonus = 0;
        }
    }
    score
}

/// The occurrence of `pat` with the best bonus at its first character,
/// searched from the end: the last one that sits on a boundary wins outright.
/// `boundary` ('word'): only occurrences that are whole words count.
fn exact_naive(text: &[char], bonus: &[i16], pat: &[char], boundary: bool) -> Option<(usize, usize, i32)> {
    let (n, m) = (text.len(), pat.len());
    if m == 0 {
        return Some((0, 0, 0));
    }
    if n < m {
        return None;
    }
    let edge = |c: char| class_of(c) <= Class::Delimiter;
    let mut best: Option<(usize, i16)> = None;
    for start in (0..=(n - m)).rev() {
        if text[start..start + m] != *pat {
            continue;
        }
        let end = start + m;
        if boundary {
            let after = if end < n { bonus[end] } else { BONUS_BOUNDARY_WHITE };
            let whole = (start == 0 || edge(text[start - 1])) && (end == n || edge(text[end]));
            if after < BONUS_BOUNDARY || !whole {
                continue;
            }
        }
        let b = if start == 0 { BONUS_BOUNDARY_WHITE } else { bonus[start] };
        if best.map_or(true, |(_, bb)| b > bb) {
            best = Some((start, b));
        }
        if b >= BONUS_BOUNDARY {
            break;
        }
    }
    let (s, b) = best?;
    let e = s + m;
    if !boundary {
        return Some((s, e, calculate_score(text, bonus, pat, s, e)));
    }
    // An underscore is a weaker word boundary than the others.
    let mut score = b as i32;
    let mut deduct = (b - BONUS_BOUNDARY) as i32 + 1;
    if s > 0 && text[s - 1] == '_' {
        score -= deduct + 1;
        deduct = 1;
    }
    if e < n && text[e] == '_' {
        score -= deduct;
    }
    score += SCORE_MATCH as i32 * m as i32 + BONUS_BOUNDARY_WHITE as i32 * (m as i32 + 1);
    Some((s, e, score))
}

/// Whitespace at both ends of the line (0, 0 for nearly every path).
fn white_ends(text: &[char]) -> (usize, usize) {
    let lead = text.iter().take_while(|c| c.is_whitespace()).count();
    let trail = if lead == text.len() { 0 } else { text.iter().rev().take_while(|c| c.is_whitespace()).count() };
    (lead, trail)
}

fn match_term(term: &Term, text: &[char], bonus: &[i16], mx: &mut Matrix) -> Option<(usize, usize, i32)> {
    let pat = &term.text[..];
    let (n, m) = (text.len(), pat.len());
    let hit = |a: usize, b: usize| (a, b, calculate_score(text, bonus, pat, a, b));
    match term.kind {
        Kind::Fuzzy => fuzzy_v2(pat, text, bonus, mx),
        Kind::Exact => exact_naive(text, bonus, pat, false),
        Kind::ExactBoundary => exact_naive(text, bonus, pat, true),
        Kind::Prefix => {
            let lead = if pat[0].is_whitespace() { 0 } else { white_ends(text).0 };
            (n >= lead + m && text[lead..lead + m] == *pat).then(|| hit(lead, lead + m))
        }
        Kind::Suffix => {
            let end = n - if pat[m - 1].is_whitespace() { 0 } else { white_ends(text).1 };
            (end >= m && text[end - m..end] == *pat).then(|| hit(end - m, end))
        }
        Kind::Equal => {
            let (lead, trail) = white_ends(text);
            let lead = if pat[0].is_whitespace() { 0 } else { lead };
            let trail = if pat[m - 1].is_whitespace() { 0 } else { trail };
            (n == lead + trail + m && text[lead..lead + m] == *pat).then(|| {
                let score = (SCORE_MATCH + BONUS_BOUNDARY_WHITE) as i32 * m as i32
                    + (BONUS_FIRST_CHAR_MULTIPLIER - 1) as i32 * BONUS_BOUNDARY_WHITE as i32;
                (lead, lead + m, score)
            })
        }
    }
}

/// The sort key of one item: smaller sorts first.
pub type Rank = (u16, u16, u16);

fn clamp16(v: i64) -> u16 {
    v.clamp(0, u16::MAX as i64) as u16
}

/// Matches one line; None when the query rejects it.
pub fn rank(query: &Query, line: &str, slab: &mut Slab) -> Option<Rank> {
    let Slab { text, raw, bonus, matrix } = slab;
    text.clear();
    raw.clear();
    bonus.clear();
    let ascii = line.is_ascii();
    if ascii {
        let t = tables();
        let mut prev = INITIAL_CLASS as usize;
        for &b in line.as_bytes() {
            let class = (t.class[b as usize] as usize).min(6);
            bonus.push(t.bonus[prev][class]);
            text.push(b.to_ascii_lowercase() as char);
            prev = class;
        }
    } else {
        let mut prev = INITIAL_CLASS;
        for c in line.chars() {
            let class = class_of(c);
            bonus.push(bonus_for(prev, class));
            let l = lower(c);
            text.push(normalize(l));
            if query.literal_terms {
                raw.push(l);
            }
            prev = class;
        }
    }
    let len = text.len();
    let mut total = 0i64;
    let mut bounds: Option<(usize, usize)> = None; // (smallest begin, largest end)
    for set in &query.sets {
        let mut matched = false;
        let mut current = (0usize, 0usize, 0i32);
        for term in set {
            // A term with a non-ASCII character cannot be in an ASCII line.
            let found = if ascii && !term.ascii {
                None
            } else {
                let hay = if term.normalize || ascii { &text[..] } else { &raw[..] };
                match_term(term, hay, bonus, matrix)
            };
            match found {
                Some(hit) => {
                    if term.inv {
                        continue;
                    }
                    current = hit;
                    matched = true;
                    break;
                }
                None if term.inv => {
                    current = (0, 0, 0);
                    matched = true;
                }
                None => {}
            }
        }
        if !matched {
            return None;
        }
        total += current.2 as i64;
        if current.0 < current.1 {
            bounds = Some(match bounds {
                Some((b, e)) => (b.min(current.0), e.max(current.1)),
                None => (current.0, current.1),
            });
        }
    }
    // Lengths and offsets are counted without the line's own outer whitespace.
    let (lead, trail) = match (text.first(), text.last()) {
        (Some(a), Some(b)) if a.is_whitespace() || b.is_whitespace() => white_ends(text),
        _ => (0, 0),
    };
    let trimmed = (len - lead - trail) as i64;
    let by_end = match bounds {
        Some((begin, end)) => {
            let white = lead.min(begin).min(len.saturating_sub(1)) as i64;
            clamp16(u16::MAX as i64 - u16::MAX as i64 * (end as i64 - white) / (trimmed + 1))
        }
        None => u16::MAX,
    };
    Some((u16::MAX - clamp16(total), by_end, clamp16(trimmed)))
}

/// A cheap rejection before the scoring: every plain term that stands alone
/// in its set must at least be a subsequence of the line (ASCII lines only;
/// the others go straight to the scoring).
#[cfg(test)]
#[inline]
pub fn may_match(query: &Query, line: &str) -> bool {
    may_match_bytes(query, line.as_bytes())
}

#[inline]
pub fn may_match_bytes(query: &Query, bytes: &[u8]) -> bool {
    if !bytes.is_ascii() {
        return true;
    }
    for set in &query.sets {
        if set.len() != 1 || set[0].inv {
            continue;
        }
        if !set[0].ascii {
            return false;
        }
        let mut it = bytes.iter();
        for want in &set[0].text {
            let w = *want as u8;
            if !it.any(|b| b.to_ascii_lowercase() == w) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(q: &str, line: &str) -> Option<Rank> {
        rank(&Query::parse(q), line, &mut Slab::default())
    }

    #[test]
    fn rejects_and_accepts() {
        assert!(score("abc", "xaxbxc").is_some());
        assert!(score("abc", "cba").is_none());
        assert!(score("relat pdf", "Docs/Relatório.pdf").is_some());
        assert!(score("relat !pdf", "Docs/Relatório.pdf").is_none());
        assert!(score("^docs pdf$", "Docs/Relatório.pdf").is_some());
        assert!(score("'tório", "Docs/Relatório.pdf").is_some());
        assert!(score("xyz | pdf", "Docs/Relatório.pdf").is_some());
        assert!(score("'docs'", "my/Docs/a.pdf").is_some());
        assert!(score("'doc'", "my/Docs/a.pdf").is_none());
    }

    #[test]
    fn a_typed_accent_is_literal() {
        assert!(score("relatorio", "Docs/Relatório.pdf").is_some());
        assert!(score("RELATÓRIO", "Docs/Relatório.pdf").is_some());
        assert!(score("relatório", "Docs/relatorio.pdf").is_none());
    }

    #[test]
    fn a_name_after_a_slash_beats_letters_inside_words() {
        let a = score("key", "config/keybinds.lua").unwrap();
        let b = score("key", "monkey/readme.md").unwrap();
        assert!(a < b);
    }

    #[test]
    fn known_scores() {
        // "fb" in "foo-bar": f at the start (16 + 9*2), a gap of three
        // (-3 -1 -1), b after a non-word character (16 + 8).
        let r = score("fb", "foo-bar").unwrap();
        assert_eq!(u16::MAX - r.0, 16 + 18 - 3 - 1 - 1 + 16 + 8);
        // A non-word character right after a "/" is a boundary too.
        assert!(score("-", "cd/-").unwrap().0 < score("-", "cd-").unwrap().0);
    }

    #[test]
    fn the_later_of_two_equal_matches_wins() {
        // Both hit "omni" right after a "/", but the folder's match ends
        // nearer the end of its path.
        let dir = score("omni", "frota/OMNI-1241/omni/").unwrap();
        let file = score("omni", "src/admin/omni.ts").unwrap();
        assert_eq!(dir.0, file.0);
        assert!(dir < file);
    }
}
