//! Linux udev rules that give the desktop user access to the keyboard. A flatpak cannot install them, so frontends
//! show them when an operation fails with [`Error::UsbPermission`](crate::Error::UsbPermission).

/// The rules file's name in `/etc/udev/rules.d/`.
pub const FILE_NAME: &str = "70-ctrl87-companion.rules";

/// The rules file's contents.
pub const RULES: &str = include_str!("../udev/70-ctrl87-companion.rules");

/// A shell command that installs [`RULES`] and applies them to connected devices (asks for the sudo password).
#[must_use]
pub fn install_command() -> String {
    format!(
        "sudo tee /etc/udev/rules.d/{FILE_NAME} > /dev/null <<'EOF'\n{RULES}EOF\n\
         sudo udevadm control --reload && sudo udevadm trigger"
    )
}
