// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]

use systemd_mount::{escape_mount_path, mount_unit_name};

#[test]
fn mount_unit_name_escapes_path_slashes() {
    // Arrange & Act & Assert
    assert_eq!(escape_mount_path("/var/lib/sigmaos"), "var-lib-sigmaos");
    assert_eq!(mount_unit_name("/var/lib/sigmaos"), "var-lib-sigmaos.mount");
}
