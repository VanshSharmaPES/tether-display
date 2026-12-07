//! Small fixes to how KDE arranges our virtual output.
//!
//! KWin remembers a layout per set of connected outputs. If a saved layout
//! (or KDE's "new display" popup) says our virtual output should *mirror* the
//! laptop panel, extend mode silently turns into mirror mode: the iPad shows
//! the laptop screen and a static screen still streams 60 fps (seen on
//! 2026-12-07). In extend mode we never want that, so we undo just the
//! mirroring and leave position/scale (the user's choices) alone.
//!
//! Uses `kscreen-doctor` (part of libkscreen, installed with Plasma).

use std::process::Command;

/// Returns the replication source id of `output`, if it is mirroring something.
fn replication_source(listing: &str, output: &str) -> Option<u32> {
    let mut in_block = false;
    for line in listing.lines() {
        let line = strip_ansi(line);
        if let Some(rest) = line.strip_prefix("Output: ") {
            // "Output: 1 Virtual-tether <uuid>"
            in_block = rest.split_whitespace().nth(1) == Some(output);
        } else if in_block {
            if let Some(v) = line.trim().strip_prefix("replication source:") {
                return v.trim().parse().ok().filter(|&id| id != 0);
            }
        }
    }
    None
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // skip "[...m"
            for c2 in chars.by_ref() {
                if c2.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Make sure `output` extends the desktop instead of mirroring another screen.
pub fn ensure_not_mirroring(output: &str) {
    let listing = match Command::new("kscreen-doctor").arg("-o").output() {
        Ok(o) => String::from_utf8_lossy(&o.stdout).into_owned(),
        Err(e) => {
            eprintln!("[host] warning: cannot run kscreen-doctor ({e}); not checking for mirroring");
            return;
        }
    };
    if let Some(src) = replication_source(&listing, output) {
        eprintln!("[host] {output} was set to mirror output {src} by a saved KDE layout; switching it to extend");
        let ok = Command::new("kscreen-doctor")
            .arg(format!("output.{output}.mirror.none"))
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            eprintln!("[host] warning: could not turn off mirroring; fix it in System Settings > Display");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "\
Output: 1 Virtual-tether 1ce8fe71-30e5-45b3-a94b-977be6b921d5
\tenabled
\tpriority 2
\treplication source:2
\x1b[01;32mOutput: \x1b[0;0m2 eDP-1 09f47d14
\treplication source:0
";

    #[test]
    fn finds_replication_for_named_output_only() {
        assert_eq!(replication_source(LISTING, "Virtual-tether"), Some(2));
        assert_eq!(replication_source(LISTING, "eDP-1"), None, "0 means not mirroring");
        assert_eq!(replication_source(LISTING, "HDMI-A-1"), None);
    }
}
