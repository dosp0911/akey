//! 다른 컴퓨터로 옮기기: 암호로 잠근 파일로 내보내기 / 가져오기.
//!
//! 파일은 표준 age 형식(scrypt 암호)이라 akey 가 없어도 `age -d 파일` 로 풀 수 있다.
//! 안에는 아래 JSON 이 들어 있다. 허용(grants)은 담지 않는다: 권한은 새 컴퓨터에서 다시 정한다.
//! `{"format":"akey-export","version":1,"group_names":[..],"secrets":{이름:{"value":..,"note":..,"group":번호}}}`

use std::collections::BTreeMap;

use age::secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::i18n::tr;
use crate::vault::{check_name, GROUP_COUNT};
use crate::SecretStore;

const FORMAT: &str = "akey-export";
const VERSION: u32 = 1;
/// 파일이 다른 곳으로 옮겨 다니므로 너무 짧은 암호는 받지 않는다
pub const MIN_PASSPHRASE_CHARS: usize = 10;
/// 내보낸 파일의 기본 확장자 (age 형식임을 드러낸다)
pub const EXTENSION: &str = "age";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub value: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// 0부터 시작하는 묶음 번호
    #[serde(default)]
    pub group: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    pub format: String,
    pub version: u32,
    #[serde(default)]
    pub group_names: Vec<String>,
    pub secrets: BTreeMap<String, Entry>,
}

/// 가져오기 결과
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    pub added: Vec<String>,
    pub overwritten: Vec<String>,
    /// 이미 있어서 건너뛴 이름 (덮어쓰기를 켜지 않았을 때)
    pub skipped: Vec<String>,
}

impl Report {
    pub fn summary(&self) -> String {
        let (a, o, s) = (self.added.len(), self.overwritten.len(), self.skipped.len());
        let mut text = tr(
            &format!("가져옴: 새로 {a}개, 덮어씀 {o}개, 건너뜀 {s}개"),
            &format!("Imported: {a} new, {o} overwritten, {s} skipped"),
            &format!("已导入：新增 {a} 个，覆盖 {o} 个，跳过 {s} 个"),
        );
        if s > 0 {
            text.push_str(&tr(
                &format!(" (이미 있음: {})", self.skipped.join(", ")),
                &format!(" (already here: {})", self.skipped.join(", ")),
                &format!("（已存在：{}）", self.skipped.join(", ")),
            ));
        }
        text
    }
}

pub fn check_passphrase(passphrase: &str) -> Result<()> {
    if passphrase.chars().count() >= MIN_PASSPHRASE_CHARS {
        Ok(())
    } else {
        Err(Error::Backend(tr(
            &format!("암호는 {MIN_PASSPHRASE_CHARS}자 이상이어야 합니다"),
            &format!("The passphrase must be at least {MIN_PASSPHRASE_CHARS} characters"),
            &format!("密码至少需要 {MIN_PASSPHRASE_CHARS} 个字符"),
        )))
    }
}

/// 저장소의 모든 시크릿을 모은다. 값을 읽으므로 인증은 부르는 쪽이 먼저 받는다.
pub fn collect(store: &dyn SecretStore) -> Result<Bundle> {
    let notes = store.notes()?;
    let groups = store.groups()?;
    let mut secrets = BTreeMap::new();
    for name in store.names()? {
        let entry = Entry { value: store.get(&name)?, note: notes.get(&name).cloned(), group: groups.group_of(&name) };
        secrets.insert(name, entry);
    }
    let mut group_names = groups.names;
    while group_names.last().is_some_and(|n| n.is_empty()) {
        group_names.pop();
    }
    Ok(Bundle { format: FORMAT.into(), version: VERSION, group_names, secrets })
}

pub fn encrypt(bundle: &Bundle, passphrase: &str) -> Result<Vec<u8>> {
    check_passphrase(passphrase)?;
    let plain = serde_json::to_vec(bundle).expect("bundle serialize");
    let recipient = age::scrypt::Recipient::new(SecretString::from(passphrase.to_owned()));
    age::encrypt(&recipient, &plain).map_err(|e| Error::Backend(e.to_string()))
}

pub fn decrypt(data: &[u8], passphrase: &str) -> Result<Bundle> {
    let identity = age::scrypt::Identity::new(SecretString::from(passphrase.to_owned()));
    let plain = age::decrypt(&identity, data).map_err(|e| match e {
        age::DecryptError::DecryptionFailed
        | age::DecryptError::KeyDecryptionFailed
        | age::DecryptError::NoMatchingKeys => {
            Error::Backend(tr("암호가 맞지 않습니다", "Wrong passphrase", "密码不正确"))
        }
        age::DecryptError::InvalidHeader | age::DecryptError::UnknownFormat => not_export(),
        other => Error::Backend(other.to_string()),
    })?;
    let bundle: Bundle = serde_json::from_slice(&plain).map_err(|_| not_export())?;
    if bundle.format != FORMAT {
        return Err(not_export());
    }
    if bundle.version > VERSION {
        return Err(Error::Backend(tr(
            "더 새로운 akey 에서 만든 파일입니다. akey 를 업데이트하세요",
            "This file was made by a newer akey. Update akey first",
            "此文件由更新版本的 akey 创建，请先更新 akey",
        )));
    }
    for name in bundle.secrets.keys() {
        check_name(name)?;
    }
    Ok(bundle)
}

fn not_export() -> Error {
    Error::Backend(tr("akey 내보내기 파일이 아닙니다", "Not an akey export file", "不是 akey 导出文件"))
}

/// 파일에 있지만 이미 저장소에 있는 이름 (덮어쓰기 전에 인증을 물을지 정할 때 쓴다)
pub fn conflicts(store: &dyn SecretStore, bundle: &Bundle) -> Result<Vec<String>> {
    let known = store.names()?;
    Ok(bundle.secrets.keys().filter(|n| known.contains(n)).cloned().collect())
}

/// 저장소에 넣는다. 이미 있는 이름은 overwrite 가 아니면 건너뛴다.
/// 덮어쓰기 인증은 부르는 쪽이 먼저 받는다. 허용(grants)은 건드리지 않는다.
/// 묶음 이름은 이 컴퓨터에서 비어 있는 칸만 채운다 (이미 붙인 이름을 바꾸지 않는다).
pub fn apply(store: &dyn SecretStore, bundle: &Bundle, overwrite: bool) -> Result<Report> {
    let known = store.names()?;
    let mut report = Report::default();
    for (name, entry) in &bundle.secrets {
        let exists = known.contains(name);
        if exists && !overwrite {
            report.skipped.push(name.clone());
            continue;
        }
        store.set(name, &entry.value)?;
        if let Some(note) = &entry.note {
            store.set_note(name, Some(note))?;
        }
        if entry.group < GROUP_COUNT {
            store.set_group(name, entry.group)?;
        }
        if exists {
            report.overwritten.push(name.clone());
        } else {
            report.added.push(name.clone());
        }
    }
    let local = store.groups()?.names;
    for (g, label) in bundle.group_names.iter().enumerate().take(GROUP_COUNT as usize) {
        if !label.is_empty() && local[g].is_empty() {
            store.set_group_name(g as u8, label)?;
        }
    }
    Ok(report)
}

/// 내보낸 파일을 본인만 읽을 수 있게 쓴다 (Unix 0600).
/// replace = false 면 이미 있는 파일을 덮어쓰지 않는다 (CLI). 앱의 저장 창은 덮어쓰기를 직접 묻는다.
pub fn write_file(path: &std::path::Path, data: &[u8], replace: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    if replace {
        options.create(true).truncate(true);
    } else {
        options.create_new(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    // mode 는 새로 만들 때만 적용되므로, 덮어쓴 파일도 0600 으로 맞춘다
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(data)
}

/// 기본 파일 이름: akey-export-YYYYMMDD.age
pub fn default_file_name() -> String {
    let days = (crate::grants::now() / 86_400.0).floor() as i64;
    let (y, m, d) = civil_from_days(days);
    format!("akey-export-{y:04}{m:02}{d:02}.{EXTENSION}")
}

/// 1970-01-01 부터의 일 수 → (연, 월, 일) (UTC, Howard Hinnant 의 알고리즘)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Grants, Groups, Vault};
    use std::sync::Mutex;

    /// 테스트용 메모리 저장소 (Vault 를 그대로 쓴다)
    #[derive(Default)]
    struct Mem(Mutex<Vault>);

    impl SecretStore for Mem {
        fn names(&self) -> Result<Vec<String>> { Ok(self.0.lock().unwrap().names()) }
        fn notes(&self) -> Result<BTreeMap<String, String>> { Ok(self.0.lock().unwrap().notes.clone()) }
        fn grants(&self) -> Grants { self.0.lock().unwrap().grants.clone() }
        fn get(&self, name: &str) -> Result<String> { self.0.lock().unwrap().get(name) }
        fn set(&self, name: &str, value: &str) -> Result<()> { self.0.lock().unwrap().set(name, value) }
        fn remove(&self, name: &str) -> Result<()> { self.0.lock().unwrap().remove(name) }
        fn update(&self, old: &str, new: &str, value: Option<&str>, note: Option<&str>) -> Result<()> {
            self.0.lock().unwrap().update(old, new, value, note)
        }
        fn set_note(&self, name: &str, note: Option<&str>) -> Result<()> { self.0.lock().unwrap().set_note(name, note) }
        fn set_grant(&self, name: &str, until: Option<f64>) -> Result<()> { self.0.lock().unwrap().set_grant(name, until) }
        fn groups(&self) -> Result<Groups> { Ok(self.0.lock().unwrap().groups()) }
        fn set_group(&self, name: &str, group: u8) -> Result<()> { self.0.lock().unwrap().set_group(name, group) }
        fn set_group_name(&self, group: u8, label: &str) -> Result<()> {
            self.0.lock().unwrap().set_group_name(group, label)
        }
        fn set_all_grant(&self, until: Option<f64>) -> Result<()> {
            self.0.lock().unwrap().set_all_grant(until);
            Ok(())
        }
        fn unset_all_grant(&self) -> Result<()> {
            self.0.lock().unwrap().unset_all_grant();
            Ok(())
        }
        fn authenticate(&self, _: &str) -> bool { true }
    }

    const PASS: &str = "correct horse battery";

    fn source() -> Mem {
        let s = Mem::default();
        s.set("OPENAI_KEY", "sk-1").unwrap();
        s.set_note("OPENAI_KEY", Some("personal")).unwrap();
        s.set("DB_PASSWORD", "multi\nline").unwrap();
        s.set_group("DB_PASSWORD", 2).unwrap();
        s.set_group_name(2, "Work").unwrap();
        s.set_grant("OPENAI_KEY", Some(0.0)).unwrap();
        s
    }

    #[test]
    fn round_trip_keeps_values_notes_and_groups_but_not_grants() {
        let file = encrypt(&collect(&source()).unwrap(), PASS).unwrap();
        let target = Mem::default();
        let report = apply(&target, &decrypt(&file, PASS).unwrap(), false).unwrap();

        assert_eq!(report.added, vec!["DB_PASSWORD", "OPENAI_KEY"]);
        assert_eq!(target.get("DB_PASSWORD").unwrap(), "multi\nline");
        assert_eq!(target.notes().unwrap().get("OPENAI_KEY").map(String::as_str), Some("personal"));
        let groups = target.groups().unwrap();
        assert_eq!(groups.group_of("DB_PASSWORD"), 2);
        assert_eq!(groups.names[2], "Work");
        assert!(target.grants().is_empty(), "access grants must not travel");
    }

    #[test]
    fn file_is_encrypted_and_wrong_passphrase_fails() {
        let file = encrypt(&collect(&source()).unwrap(), PASS).unwrap();
        assert!(file.starts_with(b"age-encryption.org/v1"));
        assert!(!file.windows(4).any(|w| w == b"sk-1"), "value must not appear in the file");
        assert!(decrypt(&file, "wrong passphrase!").is_err());
    }

    #[test]
    fn existing_names_are_skipped_unless_overwrite() {
        let bundle = collect(&source()).unwrap();
        let target = Mem::default();
        target.set("OPENAI_KEY", "mine").unwrap();
        target.set_group_name(2, "Home").unwrap();

        let report = apply(&target, &bundle, false).unwrap();
        assert_eq!(report.skipped, vec!["OPENAI_KEY"]);
        assert_eq!(target.get("OPENAI_KEY").unwrap(), "mine");
        assert_eq!(target.groups().unwrap().names[2], "Home", "local group names are kept");

        let report = apply(&target, &bundle, true).unwrap();
        assert_eq!(report.overwritten, vec!["DB_PASSWORD", "OPENAI_KEY"]);
        assert_eq!(target.get("OPENAI_KEY").unwrap(), "sk-1");
    }

    #[test]
    fn short_passphrase_and_foreign_files_are_refused() {
        assert!(encrypt(&collect(&source()).unwrap(), "short").is_err());
        assert!(decrypt(b"not an age file", PASS).is_err());
        let other = age::encrypt(&age::scrypt::Recipient::new(SecretString::from(PASS.to_owned())), b"{\"x\":1}").unwrap();
        assert!(decrypt(&other, PASS).is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_791), (2026, 12, 4));
    }
}
