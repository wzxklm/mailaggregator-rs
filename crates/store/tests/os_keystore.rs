//! 对真实系统密钥库的往返测试，CI 在三个桌面系统上运行。
#![cfg(not(target_os = "android"))]

use ma_store::{Vault, VaultError, os_keystore};

#[test]
#[ignore = "会读写系统密钥库"]
fn round_trip() {
    let service = format!("mailaggregator-test-{}", std::process::id());
    let store = os_keystore(&service).unwrap();
    assert!(store.load().unwrap().is_none());

    let (_, meta) = Vault::open(None, store.as_ref()).unwrap();
    // 重新打开一次，模拟重启应用。
    let store = os_keystore(&service).unwrap();
    let reopened = Vault::open(Some(meta.clone()), store.as_ref());

    store.delete().unwrap();
    reopened.unwrap();
    assert!(matches!(
        Vault::open(Some(meta), store.as_ref()),
        Err(VaultError::KeyLost)
    ));
    store.delete().expect("重复删除应当成功");
}
