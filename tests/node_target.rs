//! A node's target as the machines service answers it (`docs/boundary-api.md`, 「The slots」): a hub node by its hub's
//! address, the file its token is kept in and the name its agent attaches as, and an ssh node by its login, each
//! read beside the fields the engine does not use.

use bmo_voice::units::machines::{Reach, Target};
use serde_json::json;

// A deployment of any of these would cut a live talk's sound, so it waits on the talk as the voice's own does.
#[test]
fn a_live_talk_holds_the_deployment_of_every_service_its_sound_goes_through() {
  let declared: toml::Table = include_str!("../testbed.toml").parse().expect("the declaration reads");
  let held: Vec<&str> = declared["deploy"]["lean"]
    .as_array()
    .expect("the leans")
    .iter()
    .filter(|lean| lean["hold"].as_str() == Some("live-talk"))
    .flat_map(|lean| lean["repositories"].as_array().expect("repositories"))
    .filter_map(toml::Value::as_str)
    .collect();

  for service in ["jake", "bmo-node", "bmo-arbiter"] {
    assert!(held.contains(&service), "{service} is not held: {held:?}");
  }
}

#[test]
fn a_hub_node_and_an_ssh_node_read_as_the_node_service_answers_them() {
  let hub: Target = serde_json::from_value(json!({
    "nodeName": "node-b", "kind": "hub", "role": "voice", "host": "", "port": 0, "user": "", "keyPath": null,
    "shell": null, "sshOptions": [], "sshArgs": [], "hubId": "hub-a", "hubAddress": "http://hub.invalid",
    "hubTokenFile": "~/hub.env", "agentName": "node-b-agent"
  }))
  .expect("a hub node reads");

  assert_eq!(
    hub.reach,
    Reach::Hub {
      hub_url: "http://hub.invalid".to_owned(),
      token_file: "~/hub.env".to_owned(),
      agent: "node-b-agent".to_owned(),
    }
  );
  assert_eq!(hub.role.as_deref(), Some("voice"));

  let ssh: Target = serde_json::from_value(json!({
    "nodeName": "node-c", "kind": "ssh", "host": "node-c.invalid", "port": 22, "user": "someone",
    "keyPath": null, "shell": "posix", "sshOptions": ["BatchMode=yes"],
    "sshArgs": ["-o", "BatchMode=yes", "-p", "22", "someone@node-c.invalid"]
  }))
  .expect("an ssh node reads");

  assert!(matches!(ssh.reach, Reach::Ssh { port: 22, .. }));

  let Reach::Ssh { ssh_args, .. } = ssh.reach else {
    panic!("an ssh node");
  };

  assert_eq!(
    ssh_args,
    ["-o", "BatchMode=yes", "-p", "22", "someone@node-c.invalid"],
    "the login the engine opens is the target's own arguments"
  );
}
