//! Whose a container of plugin menus is.

use super::*;

#[test]
fn a_container_is_its_plugins_alone() {
    let containers = Containers::default();
    let handle = containers.create(Some(1), 9).expect("a container");
    let code = |e: Error| e.code;
    assert_eq!(
        containers.get(Some(2), handle).map(drop).map_err(code),
        Err(status::NOT_FOUND)
    );
    assert_eq!(
        containers.release(Some(2), handle).map_err(code),
        Err(status::NOT_FOUND)
    );
    assert!(containers.get(Some(1), handle).is_ok());
    assert!(containers.release(Some(1), handle).is_ok());
    assert!(containers.get(Some(1), handle).is_err());
}
