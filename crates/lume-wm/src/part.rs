// SPDX-License-Identifier: GPL-3.0-or-later
//! What a program of LumeOS can do, written in its own file, so that another one learns it without running it: an
//! older one would open a window. A mark beside the program could come from another version; this one cannot.
//!
//! It is an ELF note. Those stay when a build drops what nothing uses and strips the rest.

use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

/// Says in the file of this program what it can do: `mark_part!(b"settings-private")`, once, in its `main.rs`. More
/// than one word goes apart by a space.
#[macro_export]
macro_rules! mark_part {
    ($said:literal) => {
        const _: () = {
            #[used]
            #[unsafe(link_section = ".note.lumeos")]
            static PART: $crate::part::Note<{ $said.len() }> = $crate::part::Note::new(*$said);
        };
    };
}

const NAME: [u8; 8] = *b"LumeOS\0\0";
const NAME_LEN: u32 = 7;
const KIND: u32 = 1;

#[repr(C, align(4))]
pub struct Note<const N: usize> {
    name_len: u32,
    said_len: u32,
    kind: u32,
    name: [u8; 8],
    said: [u8; N],
}

impl<const N: usize> Note<N> {
    pub const fn new(said: [u8; N]) -> Self {
        Self { name_len: NAME_LEN, said_len: N as u32, kind: KIND, name: NAME, said }
    }
}

/// Whether the program in `file` says that it can do `what`. One that cannot be read, or says nothing, cannot. Of a
/// program that runs, `/proc/<pid>/exe` is the one that runs, also after an update replaced it.
pub fn can(file: &Path, what: &str) -> bool {
    said_in(file).is_ok_and(|said| said.split(' ').any(|word| word == what))
}

/// What the notes of `file` say.
fn said_in(file: &Path) -> io::Result<String> {
    /// The notes of a program are a few hundred bytes.
    const MOST: u64 = 64 * 1024;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "no program of this computer");
    let file = File::open(file)?;
    let mut head = [0u8; 64];
    file.read_exact_at(&mut head, 0)?;
    // 64 bits, little endian: the only one LumeOS is built for
    if !head.starts_with(b"\x7fELF\x02\x01") {
        return Err(bad());
    }
    let (table, size, count) = (long(&head, 32).ok_or_else(bad)?, short(&head, 54).ok_or_else(bad)?, short(&head, 56).ok_or_else(bad)?);
    if size != 56 {
        return Err(bad());
    }
    for at in 0..u64::from(count) {
        let mut entry = [0u8; 56];
        file.read_exact_at(&mut entry, table.checked_add(at * 56).ok_or_else(bad)?)?;
        const PT_NOTE: u32 = 4;
        let (offset, len, align) = (long(&entry, 8).ok_or_else(bad)?, long(&entry, 32).ok_or_else(bad)?, long(&entry, 48).ok_or_else(bad)?);
        if int(&entry, 0) != Some(PT_NOTE) || len > MOST {
            continue;
        }
        let mut notes = vec![0u8; len as usize];
        file.read_exact_at(&mut notes, offset)?;
        if let Some(said) = ours(&notes, if align == 8 { 8 } else { 4 }) {
            return String::from_utf8(said.to_vec()).map_err(|_| bad());
        }
    }
    Ok(String::new())
}

fn ours(mut notes: &[u8], align: usize) -> Option<&[u8]> {
    loop {
        let (name_len, said_len, kind) = (int(notes, 0)? as usize, int(notes, 4)? as usize, int(notes, 8)?);
        let said_at = (12usize.checked_add(name_len)?).checked_next_multiple_of(align)?;
        let end = said_at.checked_add(said_len)?;
        if kind == KIND && notes.get(12..12 + name_len)? == &NAME[..NAME_LEN as usize] {
            return notes.get(said_at..end);
        }
        notes = notes.get(end.checked_next_multiple_of(align)?..)?;
    }
}

fn short(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn int(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn long(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(name: &[u8], said: &[u8], align: usize) -> Vec<u8> {
        let mut out = [name.len() as u32, said.len() as u32, KIND].iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<u8>>();
        for part in [name, said] {
            out.extend(part);
            out.resize(out.len().next_multiple_of(align), 0);
        }
        out
    }

    #[test]
    fn ours_is_found_among_the_notes_of_others() {
        for align in [4, 8] {
            let all = [note(b"GNU\0", b"12345", align), note(b"LumeOS\0", b"one two", align), note(b"GNU\0", b"x", align)].concat();
            assert_eq!(ours(&all, align), Some(&b"one two"[..]), "{align}");
            // cut anywhere, it is found whole or not at all
            for cut in 0..all.len() {
                assert!(ours(&all[..cut], align).is_none_or(|said| said == b"one two"), "{align} {cut}");
            }
        }
        assert_eq!(ours(&note(b"GNU\0", b"one", 4), 4), None);
        assert_eq!(ours(&[0xff; 64], 4), None);
    }
}
