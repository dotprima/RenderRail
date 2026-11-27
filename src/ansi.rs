/// Menghapus escape sequence ANSI/VT100 dan karakter kontrol non-cetak
/// sambil mempertahankan teks UTF-8, baris baru (`\n`), dan tab (`\t`).
pub fn sanitize_ansi(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if b == 0x1b {
            i += 1;
            if i >= bytes.len() {
                break;
            }
            match bytes[i] {
                // CSI: ESC [ params intermediates final(0x40..=0x7E)
                b'[' => {
                    i += 1;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                // OSC: ESC ] ... BEL atau ESC \
                b']' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                // DCS / SOS / PM / APC: diakhiri ST (ESC \)
                b'P' | b'X' | b'^' | b'_' => {
                    i += 1;
                    while i < bytes.len() {
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                // Charset designation: ESC ( X / ESC ) X
                b'(' | b')' | b'*' | b'+' => {
                    i = (i + 2).min(bytes.len());
                }
                // 2-byte ESC sequence
                _ => {
                    i += 1;
                }
            }
            continue;
        }

        if b == b'\r' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                out.push('\n');
                i += 2;
            } else {
                // Bare CR diabaikan agar progress spinner tidak merusak tampilan.
                i += 1;
            }
            continue;
        }

        if b < 0x20 && b != b'\n' && b != b'\t' {
            i += 1;
            continue;
        }
        if b == 0x7f {
            i += 1;
            continue;
        }

        // Ambil satu karakter UTF-8 valid dari posisi byte saat ini.
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            i += 1;
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::sanitize_ansi;

    #[test]
    fn strips_sgr_cursor_and_osc_sequences() {
        let raw = "\x1b]0;Window Title\x07\x1b[32mHello\x1b[0m \x1b[1;31mWorld\x1b[2K\r\n";
        assert_eq!(sanitize_ansi(raw), "Hello World\n");
    }

    #[test]
    fn preserves_utf8_and_tabs() {
        let raw = "baris\tsatu\nbaris dua: 日本語 ✓\n";
        assert_eq!(sanitize_ansi(raw), raw);
    }

    #[test]
    fn handles_truncated_escape_without_panic() {
        assert_eq!(sanitize_ansi("abc\x1b[32"), "abc");
        assert_eq!(sanitize_ansi("abc\x1b"), "abc");
        assert_eq!(sanitize_ansi("a\x00b\x07c"), "abc");
    }
}
