//! App icons for list rows (startup apps), extracted from the exe itself.
//!
//! A startup entry's command points at an exe; its embedded icon
//! (RT_GROUP_ICON + RT_ICON resources) is rebuilt into a .ico and returned
//! as a data URL the WebView can render in an <img>. No new dependencies:
//! the PE resource directory is small enough to parse directly, and the
//! parser is unit-tested against a real Windows binary.

use base64::Engine;
use std::path::{Path, PathBuf};

fn u16le(b: &[u8], off: usize) -> Option<u16> {
    b.get(off..off + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
}

fn u32le(b: &[u8], off: usize) -> Option<u32> {
    b.get(off..off + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

struct Section {
    vaddr: u32,
    vsize: u32,
    raw_ptr: u32,
    raw_size: u32,
}

/// One resource-directory level: entries of (id, offset, is_directory).
fn dir_entries(b: &[u8], base: usize, dir_off: usize) -> Vec<(u32, usize, bool)> {
    let mut out = Vec::new();
    let named = u16le(b, base + dir_off + 12).unwrap_or(0) as usize;
    let ids = u16le(b, base + dir_off + 14).unwrap_or(0) as usize;
    for i in 0..(named + ids) {
        let e = base + dir_off + 16 + i * 8;
        let (Some(id), Some(off)) = (u32le(b, e), u32le(b, e + 4)) else {
            break;
        };
        out.push((id & 0x7fff_ffff, (off & 0x7fff_ffff) as usize, off & 0x8000_0000 != 0));
    }
    out
}

/// First data entry under a resource directory node. Handles starting at
/// either the id level (id -> lang -> data) or the lang level
/// (lang -> data).
fn first_data(b: &[u8], base: usize, dir_off: usize) -> Option<(u32, u32)> {
    for (_, off, is_dir) in dir_entries(b, base, dir_off) {
        if !is_dir {
            let rva = u32le(b, base + off)?;
            let size = u32le(b, base + off + 4)?;
            return Some((rva, size));
        }
        for (_, off2, is_dir2) in dir_entries(b, base, off) {
            if !is_dir2 {
                let rva = u32le(b, base + off2)?;
                let size = u32le(b, base + off2 + 4)?;
                return Some((rva, size));
            }
        }
    }
    None
}

/// Rebuild a .ico from an exe's icon resources. Returns the ico bytes.
pub fn extract_ico(exe: &[u8]) -> Option<Vec<u8>> {
    if exe.get(0..2)? != b"MZ" {
        return None;
    }
    let pe_off = u32le(exe, 0x3c)? as usize;
    if exe.get(pe_off..pe_off + 4)? != b"PE\0\0" {
        return None;
    }
    let coff = pe_off + 4;
    let num_sections = u16le(exe, coff + 2)? as usize;
    let opt_size = u16le(exe, coff + 16)? as usize;
    let opt = coff + 20;
    let magic = u16le(exe, opt)?;
    // Data directories start at +96 (PE32) or +112 (PE32+); resource is #2.
    let dirs = opt + if magic == 0x20b { 112 } else { 96 };
    let rsrc_rva = u32le(exe, dirs + 2 * 8)?;
    if rsrc_rva == 0 {
        return None;
    }
    let mut sections = Vec::new();
    for i in 0..num_sections {
        let s = opt + opt_size + i * 40;
        sections.push(Section {
            vsize: u32le(exe, s + 8)?,
            vaddr: u32le(exe, s + 12)?,
            raw_size: u32le(exe, s + 16)?,
            raw_ptr: u32le(exe, s + 20)?,
        });
    }
    let rva_to_off = |rva: u32| -> Option<usize> {
        for s in &sections {
            let span = s.vsize.max(s.raw_size);
            if rva >= s.vaddr && rva < s.vaddr + span {
                return Some((s.raw_ptr + (rva - s.vaddr)) as usize);
            }
        }
        None
    };
    let base = rva_to_off(rsrc_rva)?;

    // Root level: find RT_GROUP_ICON (14) and RT_ICON (3) directories.
    let mut group_dir = None;
    let mut icon_dir = None;
    for (id, off, is_dir) in dir_entries(exe, base, 0) {
        if !is_dir {
            continue;
        }
        match id {
            14 => group_dir = Some(off),
            3 => icon_dir = Some(off),
            _ => {}
        }
    }
    let group_dir = group_dir?;
    let icon_dir = icon_dir?;

    // Icon images by id.
    let mut images: std::collections::HashMap<u32, &[u8]> = std::collections::HashMap::new();
    for (id, off, is_dir) in dir_entries(exe, base, icon_dir) {
        if !is_dir {
            continue;
        }
        if let Some((rva, size)) = first_data(exe, base, off) {
            if let Some(o) = rva_to_off(rva) {
                if let Some(img) = exe.get(o..o + size as usize) {
                    images.insert(id, img);
                }
            }
        }
    }

    // Pick the icon group with the most images (the main app icon).
    let mut best: Option<&[u8]> = None;
    let mut best_count = 0u16;
    for (_, off, is_dir) in dir_entries(exe, base, group_dir) {
        if !is_dir {
            continue;
        }
        if let Some((rva, size)) = first_data(exe, base, off) {
            if let Some(o) = rva_to_off(rva) {
                if let Some(grp) = exe.get(o..o + size as usize) {
                    let count = u16le(grp, 4).unwrap_or(0);
                    if count > best_count {
                        best_count = count;
                        best = Some(grp);
                    }
                }
            }
        }
    }
    let grp = best?;
    let count = u16le(grp, 4)? as usize;

    // Rebuild: ICONDIR + ICONDIRENTRY[] + image data.
    let mut ico = Vec::new();
    ico.extend_from_slice(&grp[0..6.min(grp.len())]);
    let header_len = 6 + count * 16;
    let mut offset = header_len as u32;
    let mut body = Vec::new();
    let mut written = 0u16;
    for i in 0..count {
        let e = 6 + i * 14; // GRPICONDIRENTRY is 14 bytes
        let entry = grp.get(e..e + 14)?;
        let bytes_in_res = u32le(entry, 8)?;
        let icon_id = u16le(entry, 12)? as u32;
        let Some(img) = images.get(&icon_id) else {
            continue;
        };
        ico.extend_from_slice(&entry[0..8]); // w,h,colors,res,planes,bitcount
        ico.extend_from_slice(&bytes_in_res.to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += img.len() as u32;
        body.extend_from_slice(img);
        written += 1;
    }
    if written == 0 {
        return None;
    }
    // Patch the count if some images were missing.
    ico[4..6].copy_from_slice(&written.to_le_bytes());
    ico.extend_from_slice(&body);
    Some(ico)
}

/// Icon of an exe file as a data URL, or None when it has none / is unreadable.
/// Only the headers and the resource section are read, so even a huge
/// game exe costs a small, bounded read.
pub fn exe_icon_data_url(path: &Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();
    let head_len = file_len.min(1024 * 1024) as usize;
    let mut head = vec![0u8; head_len];
    file.read_exact(&mut head).ok()?;

    // Locate the resource section from the headers in the head chunk.
    let pe_off = u32le(&head, 0x3c)? as usize;
    let coff = pe_off + 4;
    let num_sections = u16le(&head, coff + 2)? as usize;
    let opt_size = u16le(&head, coff + 16)? as usize;
    let opt = coff + 20;
    let mut rsrc: Option<(u64, u64)> = None; // (raw_ptr, raw_size)
    let magic = u16le(&head, opt)?;
    let dirs = opt + if magic == 0x20b { 112 } else { 96 };
    let rsrc_rva = u32le(&head, dirs + 2 * 8)?;
    for i in 0..num_sections {
        let s = opt + opt_size + i * 40;
        let vsize = u32le(&head, s + 8)?;
        let vaddr = u32le(&head, s + 12)?;
        let raw_size = u32le(&head, s + 16)?;
        let raw_ptr = u32le(&head, s + 20)?;
        if rsrc_rva >= vaddr && rsrc_rva < vaddr + vsize.max(raw_size) {
            rsrc = Some((raw_ptr as u64, raw_size as u64));
        }
    }
    let (raw_ptr, raw_size) = rsrc?;
    let end = raw_ptr + raw_size;
    if end > 64 * 1024 * 1024 {
        return None;
    }
    let bytes = if (end as usize) <= head.len() {
        head
    } else {
        let mut buf = vec![0u8; end as usize];
        buf[..head.len()].copy_from_slice(&head);
        file.seek(SeekFrom::Start(raw_ptr)).ok()?;
        file.read_exact(&mut buf[raw_ptr as usize..]).ok()?;
        buf
    };
    let ico = extract_ico(&bytes)?;
    if ico.len() > 512 * 1024 {
        return None;
    }
    Some(format!(
        "data:image/x-icon;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&ico)
    ))
}

/// The exe path inside a startup command string: strips quotes and
/// arguments, expands %ENV% variables. None for shortcuts / non-exe.
pub fn command_exe_path(command: &str) -> Option<PathBuf> {
    let cmd = command.trim();
    let raw = if let Some(rest) = cmd.strip_prefix('"') {
        rest.split('"').next()?
    } else {
        // Unquoted: up to the first " -" / " /" argument, or the .exe end.
        let lower = cmd.to_ascii_lowercase();
        if let Some(pos) = lower.find(".exe") {
            &cmd[..pos + 4]
        } else {
            cmd.split_whitespace().next()?
        }
    };
    if !raw.to_ascii_lowercase().ends_with(".exe") {
        return None;
    }
    // Expand %VAR% segments.
    let mut out = String::new();
    let mut rest = raw;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let var = &after[..end];
                out.push_str(&std::env::var(var).unwrap_or_default());
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    Some(PathBuf::from(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_path_parsing() {
        assert_eq!(
            command_exe_path(r#""C:\Program Files\Steam\steam.exe" -silent"#),
            Some(PathBuf::from(r"C:\Program Files\Steam\steam.exe"))
        );
        assert_eq!(
            command_exe_path(r"C:\Windows\SysWOW64\OneDriveSetup.exe /thfirstsetup"),
            Some(PathBuf::from(r"C:\Windows\SysWOW64\OneDriveSetup.exe"))
        );
        assert_eq!(command_exe_path(r"C:\Users\EC\Desktop\app.lnk"), None);
        assert_eq!(command_exe_path(""), None);
    }

    #[test]
    fn extracts_icon_from_real_exe() {
        // Our own built app exe sits at the project root; skip if absent
        // (fresh checkout before first build).
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../NEXORA-X.exe");
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let ico = extract_ico(&bytes).expect("NEXORA-X.exe has an icon");
        assert_eq!(&ico[0..4], &[0, 0, 1, 0], "ico magic");
        let count = u16le(&ico, 4).unwrap();
        assert_eq!(count, 7, "seven icon sizes");
        assert!(exe_icon_data_url(&path).unwrap().starts_with("data:image/x-icon;base64,"));
    }

    #[test]
    fn rejects_non_pe() {
        assert!(extract_ico(b"not an exe at all").is_none());
        assert!(extract_ico(&[]).is_none());
    }
}
