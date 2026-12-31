//! The user's keys, from `keys.toml`. Only a flat `name = "hex"` subset of
//! TOML is accepted, which is all this file needs.

use xe_crypto::{hex, parse_hex};

#[derive(Debug, Clone, Default)]
pub struct Keys {
    /// Per-console key burned into the CPU's eFuses.
    pub cpu: Option<[u8; 16]>,
    /// Per-console DVD drive key (also stored in the keyvault).
    pub dvd: Option<[u8; 16]>,
    /// The key the CPU boot ROM uses to decrypt the first bootloader.
    pub onebl: Option<[u8; 16]>,
    /// The boot ROM's RSA-2048 public key structure (0x110 bytes: qword
    /// count, exponent, reserved, modulus), if the user has it. Without
    /// it the emulator stands in for signature checks made with it.
    pub rom_pubkey: Option<Vec<u8>>,
    /// What the CPU's security engine works out about itself, from which the
    /// hypervisor makes the keys to games. The same on every retail console.
    pub security_value: Option<u64>,
    /// The key to the programs of games, which the hypervisor makes from the
    /// security value. Only needed where there is no hypervisor to do it.
    pub game: Option<[u8; 16]>,
}

impl Keys {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut k = Keys::default();
        for (n, line) in text.lines().enumerate() {
            let line = line.split('#').next().unwrap().trim();
            if line.is_empty() {
                continue;
            }
            let (name, value) = line.split_once('=').ok_or_else(|| format!("keys.toml line {}: expected name = \"hex\"", n + 1))?;
            let value = value.trim().trim_matches('"').trim_matches('\'');
            let bytes = parse_hex(value).map_err(|e| format!("keys.toml line {}: {e}", n + 1))?;
            if matches!(name.trim(), "rom_pubkey" | "1bl_pubkey") {
                if bytes.len() != 0x110 {
                    return Err(format!("keys.toml line {}: rom_pubkey is {} bytes, expected 272", n + 1, bytes.len()));
                }
                k.rom_pubkey = Some(bytes);
                continue;
            }
            if name.trim() == "security_value" {
                let eight = bytes
                    .try_into()
                    .map_err(|b: Vec<u8>| format!("keys.toml line {}: security_value is {} bytes, expected 8", n + 1, b.len()))?;
                k.security_value = Some(u64::from_be_bytes(eight));
                continue;
            }
            let key: [u8; 16] =
                bytes.try_into().map_err(|b: Vec<u8>| format!("keys.toml line {}: key is {} bytes, expected 16", n + 1, b.len()))?;
            match name.trim() {
                "cpu_key" | "cpukey" => k.cpu = Some(key),
                "dvd_key" | "dvdkey" => k.dvd = Some(key),
                "onebl_key" | "1bl_key" => k.onebl = Some(key),
                "game_key" => k.game = Some(key),
                other => return Err(format!("keys.toml line {}: unknown key name `{other}`", n + 1)),
            }
        }
        Ok(k)
    }

    /// The text [`Keys::parse`] reads.
    pub fn write(&self) -> String {
        let value = self.security_value.map(u64::to_be_bytes);
        let all: [(&str, Option<&[u8]>); 6] = [
            ("cpu_key", self.cpu.as_ref().map(|k| &k[..])),
            ("dvd_key", self.dvd.as_ref().map(|k| &k[..])),
            ("onebl_key", self.onebl.as_ref().map(|k| &k[..])),
            ("rom_pubkey", self.rom_pubkey.as_deref()),
            ("security_value", value.as_ref().map(|v| &v[..])),
            ("game_key", self.game.as_ref().map(|k| &k[..])),
        ];
        all.iter().filter_map(|(name, k)| Some(format!("{name} = \"{}\"\n", hex((*k)?)))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        let k = Keys::parse(
            "# mine\ncpu_key = \"000102030405060708090A0B0C0D0E0F\"\ndvd_key='00 11 22 33 44 55 66 77 88 99 aa bb cc dd ee ff' # drive\nsecurity_value = \"0102030405060708\"\n",
        )
        .unwrap();
        assert_eq!(k.cpu.unwrap()[15], 0x0F);
        assert_eq!(k.dvd.unwrap()[10], 0xAA);
        assert!(k.onebl.is_none());
        assert_eq!(k.security_value, Some(0x0102030405060708));
        let k = Keys::parse("game_key = \"000102030405060708090A0B0C0D0E0F\"").unwrap();
        assert_eq!(Keys::parse(&k.write()).unwrap().game.unwrap()[15], 0x0F);
        assert!(Keys::parse("security_value = \"01020304\"").is_err());
        assert!(Keys::parse("cpu_key = \"0011\"").is_err());
        assert!(Keys::parse("bogus = \"000102030405060708090A0B0C0D0E0F\"").is_err());
    }
}
