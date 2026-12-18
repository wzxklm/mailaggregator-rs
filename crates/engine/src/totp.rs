//! 两步验证的动态验证码（RFC 6238）。

use hmac::{Hmac, Mac};
use ma_store::{SealContext, StoreError, Vault, rusqlite, rusqlite::params};
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use url::Url;
use zeroize::Zeroizing;

use crate::{Engine, EngineError, worker::now_millis};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Algorithm {
    #[default]
    Sha1,
    Sha256,
    Sha512,
}

impl Algorithm {
    fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "SHA1",
            Self::Sha256 => "SHA256",
            Self::Sha512 => "SHA512",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        let name = name.to_ascii_uppercase().replace('-', "");
        [Self::Sha1, Self::Sha256, Self::Sha512]
            .into_iter()
            .find(|algorithm| algorithm.name() == name)
    }
}

/// 可以修改的配置，不含密钥。
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpConfig {
    pub issuer: String,
    pub label: String,
    #[serde(default)]
    pub algorithm: Algorithm,
    #[serde(default = "default_digits")]
    pub digits: u32,
    /// 秒。
    #[serde(default = "default_period")]
    pub period: u32,
}

fn default_digits() -> u32 {
    6
}

fn default_period() -> u32 {
    30
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpCode {
    pub id: i64,
    #[serde(flatten)]
    pub config: TotpConfig,
    /// 密钥无法解密时为空。
    pub code: Option<String>,
    /// 当前验证码失效的时间，UTC 毫秒。
    pub expires_at: i64,
}

impl Engine {
    /// 全部条目及其当前的验证码。
    pub async fn totp_codes(&self) -> Result<Vec<TotpCode>, EngineError> {
        let vault = self.shared().vault()?;
        let now = now_millis();
        Ok(self
            .shared()
            .db
            .read(move |conn| {
                let mut statement = conn.prepare(
                    "SELECT id, issuer, label, sealed, algorithm, digits, period
                     FROM totp_entries ORDER BY issuer COLLATE NOCASE, label COLLATE NOCASE, id",
                )?;
                let rows = statement.query_map([], |row| {
                    let config = TotpConfig {
                        issuer: row.get("issuer")?,
                        label: row.get("label")?,
                        algorithm: Algorithm::parse(&row.get::<_, String>("algorithm")?)
                            .unwrap_or_default(),
                        digits: row.get("digits")?,
                        period: row.get("period")?,
                    };
                    Ok((row.get("id")?, config, row.get::<_, Vec<u8>>("sealed")?))
                })?;
                rows.map(|row| {
                    let (id, config, sealed): (i64, TotpConfig, _) = row?;
                    let code = vault
                        .unseal(context(id), &sealed)
                        .ok()
                        .and_then(|secret| decode_secret(&secret))
                        .map(|secret| generate(&secret, &config, now / 1000));
                    let period = i64::from(config.period.max(1)) * 1000;
                    Ok(TotpCode {
                        id,
                        config,
                        code,
                        expires_at: (now / period + 1) * period,
                    })
                })
                .collect()
            })
            .await?)
    }

    pub async fn add_totp(
        &self,
        config: TotpConfig,
        secret: Zeroizing<String>,
    ) -> Result<i64, EngineError> {
        check(&config)?;
        let secret = normalize_secret(&secret)?;
        let vault = self.shared().vault()?;
        Ok(self
            .shared()
            .db
            .write(move |txn| insert(txn, &vault, &config, &secret))
            .await?)
    }

    /// 从 `otpauth://` 地址导入。
    pub async fn import_totp(&self, uri: &str) -> Result<i64, EngineError> {
        let (config, secret) = parse_uri(uri)?;
        self.add_totp(config, secret).await
    }

    /// 修改条目。`secret` 为 `None` 时保留原有密钥。
    pub async fn update_totp(
        &self,
        id: i64,
        config: TotpConfig,
        secret: Option<Zeroizing<String>>,
    ) -> Result<(), EngineError> {
        check(&config)?;
        let secret = secret.map(|secret| normalize_secret(&secret)).transpose()?;
        let vault = self.shared().vault()?;
        self.shared()
            .db
            .write(move |txn| {
                let changed = txn.execute(
                    "UPDATE totp_entries SET issuer = ?2, label = ?3, algorithm = ?4,
                     digits = ?5, period = ?6 WHERE id = ?1",
                    params![
                        id,
                        config.issuer,
                        config.label,
                        config.algorithm.name(),
                        config.digits,
                        config.period
                    ],
                )?;
                if changed == 0 {
                    return Err(StoreError::NotFound);
                }
                match secret {
                    Some(secret) => put_secret(txn, &vault, id, &secret),
                    None => Ok(()),
                }
            })
            .await?;
        Ok(())
    }

    pub async fn delete_totp(&self, id: i64) -> Result<(), EngineError> {
        self.shared()
            .db
            .write(move |txn| {
                txn.execute("DELETE FROM totp_entries WHERE id = ?1", [id])?;
                Ok(())
            })
            .await?;
        Ok(())
    }
}

/// 新增条目。调用者负责检查配置并规范化密钥。
pub(crate) fn insert(
    conn: &rusqlite::Connection,
    vault: &Vault,
    config: &TotpConfig,
    secret: &str,
) -> Result<i64, StoreError> {
    conn.execute(
        "INSERT INTO totp_entries
         (issuer, label, sealed, algorithm, digits, period, created_at)
         VALUES (?1, ?2, x'', ?3, ?4, ?5, ?6)",
        params![
            config.issuer,
            config.label,
            config.algorithm.name(),
            config.digits,
            config.period,
            now_millis()
        ],
    )?;
    let id = conn.last_insert_rowid();
    put_secret(conn, vault, id, secret)?;
    Ok(id)
}

/// 全部条目及其密钥。任何一个无法解密都会报错，以免导出残缺的数据。
pub(crate) fn entries(
    conn: &rusqlite::Connection,
    vault: &Vault,
) -> Result<Vec<(i64, TotpConfig, Zeroizing<String>)>, StoreError> {
    let mut statement = conn.prepare(
        "SELECT id, issuer, label, sealed, algorithm, digits, period FROM totp_entries ORDER BY id",
    )?;
    let rows = statement.query_map([], |row| {
        let config = TotpConfig {
            issuer: row.get("issuer")?,
            label: row.get("label")?,
            algorithm: Algorithm::parse(&row.get::<_, String>("algorithm")?).unwrap_or_default(),
            digits: row.get("digits")?,
            period: row.get("period")?,
        };
        Ok((row.get("id")?, config, row.get::<_, Vec<u8>>("sealed")?))
    })?;
    rows.map(|row| {
        let (id, config, sealed) = row?;
        Ok((id, config, vault.unseal(context(id), &sealed)?))
    })
    .collect()
}

fn context(id: i64) -> SealContext<'static> {
    SealContext {
        scope: "totp",
        id,
        field: "secret",
    }
}

fn put_secret(
    conn: &rusqlite::Connection,
    vault: &Vault,
    id: i64,
    secret: &str,
) -> Result<(), StoreError> {
    let sealed = vault.seal(context(id), secret)?;
    conn.execute(
        "UPDATE totp_entries SET sealed = ?2 WHERE id = ?1",
        params![id, sealed],
    )?;
    Ok(())
}

pub(crate) fn check(config: &TotpConfig) -> Result<(), EngineError> {
    if !(6..=8).contains(&config.digits) {
        return Err(EngineError::InvalidTotp("位数必须是 6 到 8"));
    }
    if !(1..=3600).contains(&config.period) {
        return Err(EngineError::InvalidTotp("周期必须是 1 到 3600 秒"));
    }
    if config.issuer.trim().is_empty() && config.label.trim().is_empty() {
        return Err(EngineError::InvalidTotp("缺少名称"));
    }
    Ok(())
}

fn parse_uri(uri: &str) -> Result<(TotpConfig, Zeroizing<String>), EngineError> {
    use EngineError::InvalidTotp;
    let url = Url::parse(uri.trim()).map_err(|_| InvalidTotp("不是有效的地址"))?;
    if url.scheme() != "otpauth" {
        return Err(InvalidTotp("地址必须以 otpauth:// 开头"));
    }
    if !url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("totp"))
    {
        return Err(InvalidTotp("只支持基于时间的验证码"));
    }
    let get = |name: &str| {
        url.query_pairs()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.into_owned())
    };
    let number = |name: &str, default: u32| match get(name) {
        None => Ok(default),
        Some(text) => text.parse().map_err(|_| InvalidTotp("位数或周期无效")),
    };
    // 路径仍是百分号编码，借用查询参数的解析规则还原；先保护其中的加号。
    let path = url.path().trim_start_matches('/').replace('+', "%2B");
    let full = url::form_urlencoded::parse(format!("v={}", path.replace('&', "%26")).as_bytes())
        .next()
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default();
    let (prefix, label) = match full.split_once(':') {
        Some((prefix, label)) => (Some(prefix.trim()), label.trim()),
        None => (None, full.trim()),
    };
    let config = TotpConfig {
        issuer: get("issuer")
            .filter(|issuer| !issuer.trim().is_empty())
            .or(prefix.map(str::to_owned))
            .unwrap_or_default(),
        label: label.to_owned(),
        algorithm: match get("algorithm") {
            None => Algorithm::default(),
            Some(name) => Algorithm::parse(&name).ok_or(InvalidTotp("不支持的算法"))?,
        },
        digits: number("digits", default_digits())?,
        period: number("period", default_period())?,
    };
    check(&config)?;
    let secret = get("secret").ok_or(InvalidTotp("缺少密钥"))?;
    Ok((config, Zeroizing::new(secret)))
}

pub(crate) fn normalize_secret(secret: &str) -> Result<Zeroizing<String>, EngineError> {
    let text: String = secret
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '='))
        .map(|c| c.to_ascii_uppercase())
        .collect();
    let text = Zeroizing::new(text);
    decode_secret(&text).ok_or(EngineError::InvalidTotp("密钥不是有效的 Base32"))?;
    Ok(text)
}

/// 解码不含填充的大写 Base32。
fn decode_secret(text: &str) -> Option<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::with_capacity(text.len() * 5 / 8));
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'2'..=b'7' => byte - b'2' + 26,
            _ => return None,
        };
        buffer = (buffer << 5) | u32::from(value);
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn generate(secret: &[u8], config: &TotpConfig, seconds: i64) -> String {
    let counter = (seconds.max(0) as u64 / u64::from(config.period.max(1))).to_be_bytes();
    let hash = match config.algorithm {
        Algorithm::Sha1 => digest::<Hmac<Sha1>>(secret, &counter),
        Algorithm::Sha256 => digest::<Hmac<Sha256>>(secret, &counter),
        Algorithm::Sha512 => digest::<Hmac<Sha512>>(secret, &counter),
    };
    let offset = usize::from(hash.last().copied().unwrap_or(0) & 0x0f);
    let value = hash
        .iter()
        .skip(offset)
        .take(4)
        .fold(0u32, |value, byte| (value << 8) | u32::from(*byte))
        & 0x7fff_ffff;
    let digits = config.digits.clamp(6, 8);
    format!(
        "{:0width$}",
        value % 10u32.pow(digits),
        width = digits as usize
    )
}

fn digest<M: Mac + hmac::digest::KeyInit>(key: &[u8], data: &[u8]) -> Vec<u8> {
    // HMAC 接受任意长度的密钥，不会失败。
    <M as Mac>::new_from_slice(key)
        .map(|mac| mac.chain_update(data).finalize().into_bytes().to_vec())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(algorithm: Algorithm, digits: u32) -> TotpConfig {
        TotpConfig {
            issuer: "i".into(),
            label: "l".into(),
            algorithm,
            digits,
            period: 30,
        }
    }

    /// RFC 6238 附录 B 的测试数据。
    #[test]
    fn matches_the_standard_vectors() {
        let cases: [(Algorithm, &[u8], [&str; 2]); 3] = [
            (
                Algorithm::Sha1,
                b"12345678901234567890",
                ["94287082", "65353130"],
            ),
            (
                Algorithm::Sha256,
                b"12345678901234567890123456789012",
                ["46119246", "77737706"],
            ),
            (
                Algorithm::Sha512,
                b"1234567890123456789012345678901234567890123456789012345678901234",
                ["90693936", "47863826"],
            ),
        ];
        for (algorithm, secret, [first, last]) in cases {
            let config = config(algorithm, 8);
            assert_eq!(generate(secret, &config, 59), first);
            assert_eq!(generate(secret, &config, 20_000_000_000), last);
        }
        let short = config(Algorithm::Sha1, 6);
        assert_eq!(generate(b"12345678901234567890", &short, 59), "287082");
    }

    #[test]
    fn secrets_are_normalized() {
        let secret = normalize_secret("gezd gnbv-GY3T QOJQ gezdgnbvgy3tqojq====").unwrap();
        assert_eq!(*decode_secret(&secret).unwrap(), b"12345678901234567890");
        for bad in ["", "====", "01189", "密钥"] {
            assert!(normalize_secret(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn uris_are_parsed() {
        let (config, secret) = parse_uri(
            "otpauth://totp/Old%3Aa+b%40x.com?secret=GEZDGNBV&issuer=My%20App&algorithm=SHA256&digits=8&period=60",
        )
        .unwrap();
        assert_eq!(config.issuer, "My App");
        assert_eq!(config.label, "a+b@x.com");
        assert_eq!(config.algorithm, Algorithm::Sha256);
        assert_eq!((config.digits, config.period), (8, 60));
        assert_eq!(*secret, "GEZDGNBV");

        let (config, _) = parse_uri("otpauth://totp/GitHub:me?secret=GEZDGNBV").unwrap();
        assert_eq!((&*config.issuer, &*config.label), ("GitHub", "me"));
        assert_eq!((config.digits, config.period), (6, 30));

        for bad in [
            "https://example.com",
            "otpauth://hotp/a?secret=GEZDGNBV",
            "otpauth://totp/a",
            "otpauth://totp/a?secret=GEZDGNBV&digits=9",
            "otpauth://totp/a?secret=GEZDGNBV&period=0",
            "otpauth://totp/a?secret=GEZDGNBV&algorithm=MD5",
        ] {
            assert!(parse_uri(bad).is_err(), "{bad}");
        }
    }
}
