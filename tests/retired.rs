//! The tables a release no longer reads, taken out of the settings file before it is read (`testbed.toml`).

use bmo_voice::retired::drop_settings;
use bmo_voice::settings::Settings;

use super::support::{DataRoot, SettingsText};

#[test]
fn a_table_the_release_dropped_is_taken_out_and_the_settings_then_read() {
  let root = DataRoot::new("retired");
  let text = SettingsText {
    more: "[units.node]\naddress = \"http://[::1]:9\"\n",
    ..SettingsText::default()
  };
  let file = text.write(&root.0);
  let before = std::fs::read_to_string(&file).expect("the settings stand");
  let keys = ["units.node".to_owned(), "units.arbiter".to_owned()];

  assert!(Settings::read(&file).is_err());
  assert_eq!(drop_settings(&file, &keys).expect("dropped"), ["units.node"]);
  Settings::read(&file).expect("the settings read");
  assert_eq!(std::fs::read_to_string(file.with_extension("toml.before-drop")).expect("kept"), before);
}
