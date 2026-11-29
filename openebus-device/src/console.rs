//! The serial console: line editing and commands.

use alloc::string::String;
use alloc::vec::Vec;

/// Longest accepted input line.
pub const MAX_LINE: usize = 160;

/// Collects typed bytes into lines; tells what to echo.
#[derive(Default)]
pub struct LineEditor {
    line: String,
    /// The previous byte was CR (so a following LF does not end another line).
    after_cr: bool,
    /// Bytes of an incomplete UTF-8 character.
    pending: Vec<u8>,
}

/// The result of one typed byte.
#[derive(Debug, PartialEq, Eq)]
pub enum Input {
    /// Nothing to do.
    None,
    /// Echo this text.
    Echo(String),
    /// A complete line (echo a line break first).
    Line(String),
}

impl LineEditor {
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes one byte from the terminal.
    pub fn push(&mut self, byte: u8) -> Input {
        let after_cr = core::mem::replace(&mut self.after_cr, byte == b'\r');
        match byte {
            b'\r' | b'\n' => {
                if byte == b'\n' && after_cr {
                    return Input::None;
                }
                self.pending.clear();
                Input::Line(core::mem::take(&mut self.line))
            }
            // backspace / delete: remove the last character
            0x08 | 0x7f => {
                self.pending.clear();
                match self.line.pop() {
                    Some(_) => Input::Echo(String::from("\x08 \x08")),
                    None => Input::None,
                }
            }
            // Ctrl-C / Ctrl-U: discard the line
            0x03 | 0x15 => {
                self.pending.clear();
                self.line.clear();
                Input::Echo(String::from("^C\r\n"))
            }
            b if b < 0x20 => Input::None,
            b => {
                self.pending.push(b);
                match core::str::from_utf8(&self.pending) {
                    Ok(s) if self.line.len() + s.len() <= MAX_LINE => {
                        let s = String::from(s);
                        self.pending.clear();
                        self.line.push_str(&s);
                        Input::Echo(s)
                    }
                    Ok(_) => {
                        self.pending.clear();
                        Input::None
                    }
                    // wait for the rest of a multi-byte character
                    Err(e) if e.error_len().is_none() && self.pending.len() < 4 => Input::None,
                    Err(_) => {
                        self.pending.clear();
                        Input::None
                    }
                }
            }
        }
    }
}

/// A console command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// An empty line.
    Nothing,
    Help,
    Status,
    /// Connect to this WiFi network (open network without password).
    Wifi {
        ssid: String,
        password: String,
    },
    /// Forget the saved network: restart into the setup access point.
    WifiForget,
    /// Set the web interface password.
    Password(String),
    /// Remove the password: the web interface is open again.
    PasswordClear,
    /// Delete all settings and restart; `keep_wifi`: but the network.
    FactoryReset {
        keep_wifi: bool,
    },
    Reboot,
    /// List the owner keys.
    OwnerKeys,
    /// Trust an owner key (no button needed: the console is physical
    /// access already).
    OwnerKeyAdd {
        id: [u8; 32],
        name: String,
    },
    /// Remove the owner key in a slot.
    OwnerKeyRemove(usize),
    /// Not understood; the text says why.
    Invalid(String),
}

pub const HELP: &str = "\
commands:\r
  status                        show the adapter's state\r
  wifi <ssid> [password]        connect to a WiFi network (restarts)\r
  wifi forget                   forget the network, restart into setup\r
  password <new password>       set the web interface password\r
  password clear                remove the web interface password\r
  factory-reset [keep-wifi]     delete all settings (restarts)\r
  owner-key                     list your signing keys (trusted besides the built-in)\r
  owner-key add <key id> <name> trust your key (openebus image key-id <key.pem>)\r
  owner-key remove <slot>       no longer trust it\r
  reboot                        restart\r
  help                          this text\r
Use \"double quotes\" for values with spaces, \\\" and \\\\ inside them.\r
";

/// Splits a line into words; `"..."` keeps spaces, `\"` and `\\` escape.
pub fn split_words(line: &str) -> Result<Vec<String>, &'static str> {
    let mut words = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace()).is_some() {}
        let Some(&first) = chars.peek() else {
            return Ok(words);
        };
        let mut word = String::new();
        if first == '"' {
            chars.next();
            loop {
                match chars.next() {
                    None => return Err("missing closing quote"),
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some(c @ ('"' | '\\')) => word.push(c),
                        Some(c) => {
                            word.push('\\');
                            word.push(c);
                        }
                        None => return Err("missing closing quote"),
                    },
                    Some(c) => word.push(c),
                }
            }
            if chars.peek().is_some_and(|c| !c.is_whitespace()) {
                return Err("expected a space after the closing quote");
            }
        } else {
            while let Some(c) = chars.next_if(|c| !c.is_whitespace()) {
                word.push(c);
            }
        }
        words.push(word);
    }
}

/// Parses a typed line.
pub fn parse(line: &str) -> Command {
    let words = match split_words(line) {
        Ok(words) => words,
        Err(e) => return Command::Invalid(String::from(e)),
    };
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let invalid = |s: &str| Command::Invalid(String::from(s));
    match words.as_slice() {
        [] => Command::Nothing,
        ["help" | "?"] => Command::Help,
        ["status"] => Command::Status,
        ["reboot"] => Command::Reboot,
        ["wifi", "forget"] => Command::WifiForget,
        ["wifi", ssid] => wifi(ssid, ""),
        ["wifi", ssid, password] => wifi(ssid, password),
        ["wifi", ..] => invalid("usage: wifi <ssid> [password] | wifi forget"),
        ["password", "clear"] => Command::PasswordClear,
        ["password", password] => Command::Password(String::from(*password)),
        ["password", ..] => invalid("usage: password <new password> | password clear"),
        ["factory-reset"] => Command::FactoryReset { keep_wifi: false },
        ["factory-reset", "keep-wifi"] => Command::FactoryReset { keep_wifi: true },
        ["factory-reset", ..] => invalid("usage: factory-reset [keep-wifi]"),
        ["owner-key"] => Command::OwnerKeys,
        ["owner-key", "add", id, name] => match crate::ownerkeys::parse_id(id) {
            Ok(id) => Command::OwnerKeyAdd {
                id,
                name: String::from(*name),
            },
            Err(e) => invalid(e.message()),
        },
        ["owner-key", "remove", slot] => match slot.parse() {
            Ok(slot) => Command::OwnerKeyRemove(slot),
            Err(_) => invalid("usage: owner-key remove <slot>"),
        },
        ["owner-key", ..] => invalid(
            "usage: owner-key | owner-key add <key id> <name> | owner-key remove <slot> (quote a name with spaces)",
        ),
        [other, ..] => Command::Invalid(alloc::format!("unknown command {other:?}, try help")),
    }
}

/// Checks a WiFi network's SSID and password (empty: open network).
pub fn validate_wifi(ssid: &str, password: &str) -> Result<(), &'static str> {
    if ssid.is_empty() || ssid.len() > 32 {
        return Err("the SSID must have 1 to 32 bytes");
    }
    // WPA2: 8..63 characters (or none for an open network)
    if !password.is_empty() && !(8..=63).contains(&password.len()) {
        return Err("the WiFi password must have 8 to 63 characters");
    }
    Ok(())
}

fn wifi(ssid: &str, password: &str) -> Command {
    match validate_wifi(ssid, password) {
        Ok(()) => Command::Wifi {
            ssid: String::from(ssid),
            password: String::from(password),
        },
        Err(e) => Command::Invalid(String::from(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(editor: &mut LineEditor, bytes: &[u8]) -> Vec<Input> {
        bytes
            .iter()
            .map(|&b| editor.push(b))
            .filter(|i| *i != Input::None)
            .collect()
    }

    fn line(s: &str) -> Input {
        Input::Line(String::from(s))
    }

    #[test]
    fn editing() {
        let mut e = LineEditor::new();
        let out = feed(&mut e, b"helo\x7f\x7flp\r\n");
        assert_eq!(out.last(), Some(&line("help")));
        assert!(out.contains(&Input::Echo(String::from("\x08 \x08"))));
        // CR LF ends one line, LF alone too, CR alone too
        assert_eq!(feed(&mut e, b"a\nb\rc\r\n"), {
            let mut v = Vec::new();
            for (c, l) in [("a", "a"), ("b", "b"), ("c", "c")] {
                v.push(Input::Echo(String::from(c)));
                v.push(line(l));
            }
            v
        });
        // backspace on an empty line does nothing
        assert_eq!(feed(&mut e, b"\x08"), []);
        // Ctrl-C discards
        let out = feed(&mut e, b"xyz\x03\r");
        assert_eq!(out.last(), Some(&line("")));
    }

    #[test]
    fn utf8_and_length() {
        let mut e = LineEditor::new();
        let out = feed(&mut e, "wifi Café\r".as_bytes());
        assert_eq!(out.last(), Some(&line("wifi Café")));
        let long = [b'x'; MAX_LINE + 10];
        let out = feed(&mut e, &long);
        assert_eq!(out.len(), MAX_LINE);
    }

    #[test]
    fn words() {
        assert_eq!(
            split_words(r#" wifi "My Net" "pa\"ss word" "#).unwrap(),
            ["wifi", "My Net", "pa\"ss word"]
        );
        assert_eq!(split_words(r#"a "b"#), Err("missing closing quote"));
        assert_eq!(
            split_words(r#""a"b"#),
            Err("expected a space after the closing quote")
        );
        assert_eq!(split_words("   ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn commands() {
        assert_eq!(parse(""), Command::Nothing);
        assert_eq!(parse("help"), Command::Help);
        assert_eq!(
            parse(r#"wifi "My Net" secret123"#),
            Command::Wifi {
                ssid: String::from("My Net"),
                password: String::from("secret123")
            }
        );
        assert_eq!(
            parse("wifi Open"),
            Command::Wifi {
                ssid: String::from("Open"),
                password: String::new()
            }
        );
        assert_eq!(parse("wifi forget"), Command::WifiForget);
        assert_eq!(
            parse("factory-reset"),
            Command::FactoryReset { keep_wifi: false }
        );
        assert_eq!(
            parse("factory-reset keep-wifi"),
            Command::FactoryReset { keep_wifi: true }
        );
        assert!(matches!(parse("factory-reset now"), Command::Invalid(_)));
        assert_eq!(parse("owner-key"), Command::OwnerKeys);
        assert_eq!(
            parse(&alloc::format!(
                "owner-key add {} \"my laptop\"",
                "ab".repeat(32)
            )),
            Command::OwnerKeyAdd {
                id: [0xab; 32],
                name: String::from("my laptop")
            }
        );
        assert!(matches!(parse("owner-key add 12 x"), Command::Invalid(_)));
        assert_eq!(parse("owner-key remove 1"), Command::OwnerKeyRemove(1));
        assert!(matches!(parse("owner-key remove x"), Command::Invalid(_)));
        assert!(matches!(parse("wifi net short"), Command::Invalid(_)));
        assert!(matches!(parse("wifi"), Command::Invalid(_)));
        assert_eq!(
            parse(r#"password "a b c d e""#),
            Command::Password(String::from("a b c d e"))
        );
        assert_eq!(parse("password clear"), Command::PasswordClear);
        assert!(matches!(parse("frobnicate"), Command::Invalid(_)));
    }
}
