//! Read an existing Google Play Games shortcut as data. The executable,
//! options, working directory and icon in a shortcut are never launched.
const PACKAGE: &str = "com.supercell.brawlstars";
const PREFIX: &str = "googleplaygames://launch/?";

#[derive(PartialEq, Eq, Debug)]
pub struct Launch {
    player: u32,
    library: Option<u32>,
}

fn number(s: &str) -> Option<u32> {
    let n = s.parse::<u32>().ok()?;
    (n.to_string() == s).then_some(n)
}

impl Launch {
    pub fn from_argument(text: &str) -> Option<Self> {
        let uri = match text.strip_prefix('"') {
            Some(part) => part.strip_suffix('"')?,
            None => text,
        };
        let mut package = None;
        let mut player = None;
        let mut library = None;
        for pair in uri.strip_prefix(PREFIX)?.split('&') {
            let (field, value) = pair.split_once('=')?;
            match field {
                "id" if package.is_none() && value == PACKAGE => package = Some(value),
                "pid" if player.is_none() => player = Some(number(value)?),
                "lid" if library.is_none() => library = Some(number(value)?),
                _ => return None,
            }
        }
        package?;
        Some(Self {
            player: player?,
            library,
        })
    }

    pub fn from_internet_shortcut(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > 16 * 1024 {
            return None;
        }
        let decoded;
        let text = if let Some(raw) = bytes.strip_prefix(&[0xff, 0xfe]) {
            let (words, extra) = raw.as_chunks::<2>();
            if !extra.is_empty() {
                return None;
            }
            decoded = String::from_utf16(
                &words
                    .iter()
                    .copied()
                    .map(u16::from_le_bytes)
                    .collect::<Vec<_>>(),
            )
            .ok()?;
            decoded.as_str()
        } else {
            std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes)).ok()?
        };
        if text.contains('\0') {
            return None;
        }
        let mut section = false;
        let mut url = None;
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line.eq_ignore_ascii_case("[InternetShortcut]");
            } else if let Some((name, value)) = line.split_once('=')
                && name.trim().eq_ignore_ascii_case("URL")
            {
                if url.is_some() || !section {
                    return None;
                }
                url = Some(Self::from_argument(value.trim())?);
            }
        }
        url
    }

    pub fn uri(&self) -> String {
        let mut result = format!("{PREFIX}pid={}&id={PACKAGE}", self.player);
        if let Some(id) = self.library {
            result.push_str(&format!("&lid={id}"));
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const URI: &str = "googleplaygames://launch/?pid=2&id=com.supercell.brawlstars";
    #[test]
    fn canonicalizes_only_the_recorded_game() {
        let link = Launch::from_argument(&format!("\"{URI}&lid=41\"")).unwrap();
        assert_eq!(link.uri(), format!("{URI}&lid=41"));
        assert_eq!(
            Launch::from_argument(&format!("{PREFIX}id={PACKAGE}&pid=1"))
                .unwrap()
                .uri(),
            format!("{PREFIX}pid=1&id={PACKAGE}")
        );
        for malformed in [
            "&id=com.supercell.brawlstars",
            "&pid=1",
            "&lid=1&lid=2",
            "/",
            " --args",
            "&lid=-1",
            "&lid=03",
            "&lid=4294967296",
            "&x=0",
        ] {
            assert!(Launch::from_argument(&format!("{URI}{malformed}")).is_none());
        }
        for uri in [
            URI.replace("pid=2&", ""),
            URI.replace("id=com", "id=org"),
            URI.replace("pid=2", "pid=+2"),
            format!("\"{URI}"),
        ] {
            assert!(Launch::from_argument(&uri).is_none());
        }
    }

    #[test]
    fn shortcut_encodings_and_ambiguous_values() {
        let file = format!("[InternetShortcut]\r\nURL={URI}\r\n");
        let wide: Vec<_> = format!("\u{feff}{file}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        for bytes in [file.as_bytes(), wide.as_slice()] {
            assert_eq!(Launch::from_internet_shortcut(bytes).unwrap().uri(), URI);
        }
        for invalid in [
            format!("{file}URL={URI}"),
            format!("URL={URI}"),
            file.replace("InternetShortcut", "Other"),
            format!("{file}\0"),
            format!("{file}{}", "x".repeat(16384)),
        ] {
            assert!(Launch::from_internet_shortcut(invalid.as_bytes()).is_none());
        }
        assert!(Launch::from_internet_shortcut(&wide[0..wide.len() - 1]).is_none());
    }
}
