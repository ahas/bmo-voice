//! What the unit command answers where an install step asks it (`docs/boundary-api.md`, 「The command line」).

use std::process::Command;

// The install steps pass over their work on 3, so a slot nothing fills must end so and say nothing.
#[test]
fn a_slot_on_a_machine_with_no_account_service_ends_3_and_prints_nothing() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("slot-{}", std::process::id()));
  std::fs::create_dir_all(&dir).unwrap();
  let ran = Command::new(env!("CARGO_BIN_EXE_bmo-voice"))
    .args(["slot", "agency/cards"])
    .env("BMO_DATA_DIR", &dir)
    .output()
    .unwrap();
  std::fs::remove_dir_all(&dir).unwrap();

  assert_eq!(ran.status.code(), Some(3), "{}", String::from_utf8_lossy(&ran.stderr));
  assert!(ran.stdout.is_empty(), "{}", String::from_utf8_lossy(&ran.stdout));
}
