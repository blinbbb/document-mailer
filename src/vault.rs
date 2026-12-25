use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::{Aead, Payload}};
use anyhow::{Context, Result, anyhow, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::{RngCore, rngs::OsRng};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs::File, io::{Read, Write}, path::Path};
use zeroize::Zeroizing;

const FORMAT: &[u8; 8] = b"DMVAULT1";
const HEADER_SIZE: usize = FORMAT.len() + 16 + 12;
const MAX_FILE: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub struct Profile {
    pub host: String,
    pub port: u16,
    pub starttls: bool,
    pub login: String,
    pub sender_address: String,
    pub sender_name: String,
    pub password: Zeroizing<String>,
    #[serde(default)]
    pub sent_copy: Option<SentCopy>,
}

#[derive(Serialize, Deserialize)]
pub struct SentCopy {
    pub host: String,
    pub port: u16,
    pub folder: String,
}

pub type Profiles = BTreeMap<String, Profile>;

pub fn identifier() -> String {
    let mut random = [0u8; 16];
    OsRng.fill_bytes(&mut random);
    random.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn key(master: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let mut key = Zeroizing::new([0; 32]);
    let params = Params::new(64 * 1024, 3, 4, Some(32)).map_err(|error| anyhow!("{error}"))?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(master.as_bytes(), salt, key.as_mut())
        .map_err(|error| anyhow!("Не удалось получить ключ хранилища: {error}"))?;
    Ok(key)
}

pub fn read(path: &Path, master: &str) -> Result<Profiles> {
    let mut data = Vec::new();
    File::open(path).context("Не удалось открыть хранилище паролей")?
        .take(MAX_FILE + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 <= MAX_FILE && data.len() >= HEADER_SIZE + 16 &&
        data.starts_with(FORMAT), "Неизвестный или повреждённый файл хранилища");
    let (header, encrypted) = data.split_at(HEADER_SIZE);
    let (salt, nonce) = header[FORMAT.len()..].split_at(16);
    let key = key(master, salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| anyhow!("Ошибка ключа хранилища"))?;
    let plaintext = Zeroizing::new(cipher.decrypt(Nonce::from_slice(nonce), Payload {
        msg: encrypted, aad: header,
    }).map_err(|_| anyhow!("Мастер-пароль неверен или хранилище повреждено"))?);
    serde_json::from_slice(&plaintext).context("Неверный формат записей хранилища")
}

pub fn write(path: &Path, master: &str, profiles: &Profiles) -> Result<()> {
    let mut salt = [0; 16];
    let mut nonce = [0; 12];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    let mut header = Vec::from(FORMAT.as_slice());
    header.extend(salt);
    header.extend(nonce);
    let key = key(master, &salt)?;
    let cipher = Aes256Gcm::new_from_slice(key.as_ref()).map_err(|_| anyhow!("Ошибка ключа хранилища"))?;
    let plaintext = Zeroizing::new(serde_json::to_vec(profiles)?);
    let encrypted = cipher.encrypt(Nonce::from_slice(&nonce), Payload {
        msg: &plaintext, aad: &header,
    }).map_err(|_| anyhow!("Не удалось зашифровать хранилище"))?;
    ensure!(encrypted.len() + header.len() <= MAX_FILE as usize, "Хранилище слишком большое");
    let mut file = tempfile::NamedTempFile::new_in(path.parent().context("Нет папки хранилища")?)?;
    file.write_all(&header)?;
    file.write_all(&encrypted)?;
    file.as_file().sync_all()?;
    file.persist(path).context("Не удалось сохранить хранилище")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_secrets_require_the_master_password_and_detect_tampering() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("vault.enc");
        let mut profiles = Profiles::new();
        profiles.insert("test".into(), Profile {
            host: "smtp.example.test".into(), port: 465, starttls: false, login: "sender".into(),
            sender_address: "sender@example.test".into(), sender_name: String::new(),
            password: Zeroizing::new("test-app-password".into()), sent_copy: None,
        });
        write(&path, "test master phrase", &profiles)?;
        let first = std::fs::read(&path)?;
        assert!(!first.windows(17).any(|bytes| bytes == b"test-app-password"));
        assert!(read(&path, "wrong master").is_err());
        assert_eq!(read(&path, "test master phrase")?["test"].password.as_str(), "test-app-password");
        write(&path, "test master phrase", &profiles)?;
        let mut second = std::fs::read(&path)?;
        assert_ne!(first, second);
        *second.last_mut().unwrap() ^= 1;
        std::fs::write(&path, second)?;
        assert!(read(&path, "test master phrase").is_err());
        Ok(())
    }
}
