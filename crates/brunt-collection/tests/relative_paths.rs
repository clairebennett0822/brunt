//! Dedicated integration test binary for relative-path collection discovery.
//!
//! Kept in its own test binary so mutating the process working directory
//! cannot race with other integration tests.

use std::env;
use std::path::{Path, PathBuf};

use brunt_collection::{ResolvedAuth, load_request_file};

struct CwdGuard {
    original: PathBuf,
}

impl CwdGuard {
    fn enter(dir: &Path) -> Self {
        let original = env::current_dir().expect("read current_dir");
        env::set_current_dir(dir).expect("set current_dir");
        Self { original }
    }
}

impl Drop for CwdGuard {
    fn drop(&mut self) {
        let _ = env::set_current_dir(&self.original);
    }
}

fn ecommerce_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ecommerce")
}

#[test]
fn load_request_file_discovers_enclosing_collection_from_relative_paths() {
    let root = ecommerce_root();
    let orders_dir = root.join("orders");
    let _guard = CwdGuard::enter(&orders_dir);
    let expected_root = env::current_dir()
        .expect("read current_dir")
        .parent()
        .expect("orders has parent collection root")
        .to_path_buf();

    // 1. Bare filename in cwd (`path.parent() == Some("")`).
    let list = load_request_file("list.yml").expect("load bare relative filename");
    assert_eq!(list.request.name, "List Orders");
    assert_eq!(
        list.collection_root.as_deref(),
        Some(expected_root.as_path())
    );
    assert_eq!(
        list.request.effective_auth,
        ResolvedAuth::Bearer {
            token: "{{token}}".to_owned(),
        }
    );
    assert_eq!(list.request.inherited_scripts.len(), 1);
    assert!(list.environment("staging").is_some());
    assert!(list.brunt_config.is_some());

    // 2. Nested relative path (`nested/detail.yml`) must traverse up past `nested` to `.` and `..`.
    let detail = load_request_file("nested/detail.yml").expect("load nested relative path");
    assert_eq!(detail.request.name, "Order Detail");
    assert_eq!(
        detail.collection_root.as_deref(),
        Some(expected_root.as_path())
    );
    assert_eq!(
        detail.request.effective_auth,
        ResolvedAuth::Bearer {
            token: "{{token}}".to_owned(),
        }
    );
    assert_eq!(detail.request.inherited_scripts.len(), 1);

    // 3. Parent-traversal relative path (`../auth/login.yml`) must normalize `..`
    //    and inherit `auth/folder.yml` rather than `orders/folder.yml`.
    let login = load_request_file("../auth/login.yml").expect("load sibling relative path");
    assert_eq!(login.request.name, "Login");
    assert_eq!(
        login.collection_root.as_deref(),
        Some(expected_root.as_path())
    );
    assert_eq!(
        login.request.effective_auth,
        ResolvedAuth::Basic {
            username: "{{user}}".to_owned(),
            password: "{{password}}".to_owned(),
        }
    );
    assert!(login.request.inherited_scripts.is_empty());
}
