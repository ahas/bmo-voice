//! A voice node's own shell (`docs/boundary-api.md`, 「The speech API」): how a node is reached, as the machines service
//! answers for it, and a call of the speech server made there, curl its asker. The server listens on the node's
//! loopback alone, so every call goes through that shell: the request handed in on standing input, the asker started
//! apart on the node by the same command that follows its answer, which is read as it is written and handed on a
//! piece at a time, each command lasting a few seconds and the next taking up where the last stopped, and every file
//! of the call removed, the asker ended first where the call is let go of before it. Every command answers within
//! the node's answer clock.

use std::collections::BTreeMap;
use std::fmt;
use std::process::Stdio;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::rejoined::Rejoined;
use super::shell_word;
use crate::context::Clocks;
use crate::now_ms;
use crate::units::Units;
use crate::units::hub::{Broken, ExecEnd, HubTarget, hub_exec, hub_upload};
use crate::units::machines::Reach;

/// The voice's own name: the service the card master grants its cards of, and the one a node's row may reserve
/// the node for.
pub const SERVICE: &str = "voice";

/// The start of the work key every line forwarded by the speech API asks its demand with.
pub const WORK: &str = "voice:speech:";

// The folder of the voice's own on a node, and the node's own copy of the speech server's token, both relative to its
// home.
const PLACE: &str = "bmo-voice";
const SPEECH_TOKEN: &str = ".config/bmo-voice/speech.token";

// What every call sweeps from the node's call folder first: the files of a call whose asker has let go of its lock
// and of which nothing has been written for an hour, and any file an hour old with no lock of its own beside it. A
// call whose asker still holds its lock is never swept, however long it runs; a fresh call is passed over before its
// lock is even tried, so the sweep never stands in the way of a call starting.
const SWEEP: &str = r#"for l in "$d"/*.lock; do [ -e "$l" ] || continue; c="${l%.lock}"; [ -z "$(find "$d" -maxdepth 1 -name "${c##*/}.*" -mmin -60 -print -quit)" ] && flock -n "$l" true 2>/dev/null && rm -f "$c".*; done
find "$d" -maxdepth 1 -type f ! -name "*.lock" -mmin +60 | while IFS= read -r f; do [ -e "${f%.*}.lock" ] || rm -f "$f"; done"#;

// The longest one command follows a call on the node, a piece well inside the five minutes a hub node lets one
// command run; the next command takes up at the byte the last one stopped at.
const FOLLOW_SECONDS: i64 = 10;

// The most sound one command carries, well inside the 8 MiB a hub node's hub lets one command say (base64 writes four
// bytes for every three), and the most of it in one line.
const SLICE_BYTES: u64 = 4 * 1024 * 1024;
const LINE_BYTES: u64 = 256 * 1024;
// The most bytes a hub node's command carries on its standing input: they go in one environment variable as base64,
// which Linux holds to 128 KiB. A larger body goes up as a file.
const HUB_INPUT_MOST: usize = 72 * 1024;

// How long after the connection to a node was lost a call is taken up again.
const RECONNECT_EVERY: Duration = Duration::from_secs(1);

// ssh reports its own failure to connect, log in or keep the channel as this; every other code is the command's.
const SSH_FAILED: i32 = 255;

/// Why a voice node was not reached: the English reason, never the line, so a run's log may carry it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NodeError(String);

impl fmt::Display for NodeError {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "voice node unreachable: {}", self.0)
  }
}

fn unreachable(reason: impl Into<String>) -> NodeError {
  NodeError(reason.into())
}

// How a command on a node ended: its exit, and what it said on its error stream.
struct Ended {
  code: Option<i32>,
  stderr: String,
}

/// How a node's own shell is reached: an ssh node over a batch login, a hub node through its hub; a node whose login
/// answers in PowerShell runs no bash command and is out of reach.
#[derive(Clone)]
enum Reached {
  Ssh { args: Vec<String>, host: String },
  Hub(HubTarget),
  PowerShell(String),
}

/// A node's own shell: a command run there as bash runs it, with bytes on its standing input, each command answering
/// within the node's answer clock or failing as the node not answering.
#[derive(Clone)]
pub struct NodeShell {
  reached: Reached,
  clocks: Clocks,
}

impl NodeShell {
  /// Whether the node's shell runs a command now.
  pub async fn answers(&self) -> Result<(), NodeError> {
    let ran = self.run("true", None).await.map_err(|why| unreachable(why.why()))?;

    if ran.code != Some(0) {
      return Err(unreachable(tail(ran.stderr.trim(), 300)));
    }

    Ok(())
  }

  // Whether a command's standing input holds these bytes.
  fn carries(&self, bytes: &[u8]) -> bool {
    !matches!(self.reached, Reached::Hub(_)) || bytes.len() <= HUB_INPUT_MOST
  }

  // A call's body written into its folder on a hub node ahead of the call, through the hub's upload, which takes an
  // absolute path; the folder is asked for its own.
  async fn stage(&self, id: &str, bytes: &[u8]) -> Result<(), Broken> {
    let Reached::Hub(target) = &self.reached else {
      return Ok(());
    };
    let mut folder = String::new();
    let command =
      format!("{}\n{}", call_folder(), r#"mkdir -p "$d" && chmod 700 "$d" && printf '%s\n' "$d""#);
    let ran = self.run_lines(&command, None, &mut |line| folder = line.to_owned()).await?;

    if ran.code != Some(0) || folder.is_empty() {
      let why = format!("the call folder was not made: {}", tail(ran.stderr.trim(), 300));

      return Err(Broken::Failed(why));
    }

    let within = self.clocks.node_answer;

    self
      .clocks
      .within(within, hub_upload(target, &format!("{folder}/{id}.in"), bytes.to_vec()))
      .await
      .unwrap_or_else(|| Err(Broken::Failed(format!("it took no upload within {}", span(within)))))
  }

  // A failure to reach the node at all, or a command it did not answer within the clock, as the call's error; a
  // command that ran and failed is a run.
  async fn run(&self, command: &str, input: Option<&[u8]>) -> Result<Ended, Broken> {
    self.run_lines(command, input, &mut |_| {}).await
  }

  // A command whose standard output is handed on a line at a time as the node says it, within the node's answer
  // clock.
  async fn run_lines(
    &self,
    command: &str,
    input: Option<&[u8]>,
    on_line: &mut (dyn FnMut(&str) + Send),
  ) -> Result<Ended, Broken> {
    let within = self.clocks.node_answer;

    self
      .clocks
      .within(within, self.reached.stream(command, input, on_line))
      .await
      .unwrap_or_else(|| Err(Broken::Failed(format!("it did not answer within {}", span(within)))))
  }
}

impl Reached {
  async fn stream(
    &self,
    command: &str,
    input: Option<&[u8]>,
    on_line: &mut (dyn FnMut(&str) + Send),
  ) -> Result<Ended, Broken> {
    match self {
      Self::Ssh { args, host } => ssh_stream(args, host, command, input, on_line).await,
      Self::Hub(target) => {
        let mut env = BTreeMap::new();
        let mut text = format!("{{\n{command}\n}} < /dev/null");

        if let Some(bytes) = input {
          env.insert("BMO_NODE_INPUT".to_owned(), STANDARD.encode(bytes));
          text = format!("printf '%s' \"$BMO_NODE_INPUT\" | base64 -d | {{\n{command}\n}}");
        }

        let started = std::sync::Arc::new(Mutex::new(None));
        let end = hub_exec(target, &text, &env, started, |line: &str| on_line(line)).await;

        match end {
          ExecEnd::Exit { code, stderr } => Ok(Ended {
            code: code.and_then(|code| i32::try_from(code).ok()),
            stderr,
          }),
          ExecEnd::Error(broken) => Err(broken),
        }
      }
      Self::PowerShell(address) => Err(Broken::Failed(format!(
        "{address} answers in Windows PowerShell and runs no bash command"
      ))),
    }
  }
}

// A command on an ssh node. A last line with no newline is handed on only where the connection held.
async fn ssh_stream(
  args: &[String],
  host: &str,
  command: &str,
  input: Option<&[u8]>,
  on_line: &mut (dyn FnMut(&str) + Send),
) -> Result<Ended, Broken> {
  let failed = |why: std::io::Error| Broken::Failed(format!("ssh to {host} failed: {why}"));
  let mut child = tokio::process::Command::new("ssh")
    .args(args)
    .arg(format!("bash -c {}", shell_word(command)))
    .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()
    .map_err(|why| Broken::Failed(format!("ssh could not be started: {why}")))?;
  let mut fed = Ok(());

  if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
    fed = stdin.write_all(bytes).await;
  }

  let mut said_on_stderr = child.stderr.take();
  let complaint = tokio::spawn(async move {
    let mut bytes = Vec::new();

    if let Some(stream) = said_on_stderr.as_mut() {
      let _ = stream.read_to_end(&mut bytes).await;
    }

    String::from_utf8_lossy(&bytes).into_owned()
  });
  let mut line = Vec::new();

  if let Some(stdout) = child.stdout.take() {
    let mut stdout = tokio::io::BufReader::new(stdout);

    while stdout.read_until(b'\n', &mut line).await.map_err(failed)? > 0 && line.ends_with(b"\n") {
      let text = String::from_utf8_lossy(&line);

      if !text.trim().is_empty() {
        on_line(text.trim_end_matches(['\r', '\n']));
      }

      line.clear();
    }
  }

  let status = child.wait().await.map_err(failed)?;
  let stderr = complaint.await.unwrap_or_default();

  if status.code() == Some(SSH_FAILED) {
    return Err(Broken::Lost(format!("ssh to {host} failed: {}", tail(stderr.trim(), 300))));
  }

  fed.map_err(|why| Broken::Failed(format!("ssh to {host} took no input: {why}")))?;

  let rest = String::from_utf8_lossy(&line);

  if !rest.trim().is_empty() {
    on_line(&rest);
  }

  Ok(Ended {
    code: status.code(),
    stderr,
  })
}

fn tail(text: &str, most: usize) -> String {
  let count = text.chars().count();

  text.chars().skip(count.saturating_sub(most)).collect()
}

/// A span as a person reads it: whole seconds where it is whole, tenths otherwise.
pub fn span(span: Duration) -> String {
  if span.subsec_millis() == 0 {
    format!("{} s", span.as_secs())
  } else {
    format!("{:.1} s", span.as_secs_f64())
  }
}

/// The shell of a node by its name, as whoever keeps the machines says it is reached within that answer's clock, every
/// command on it answering within the node's answer clock, both counted on `clocks`. A name the service does not
/// list, a node that cannot be reached as it stands, a node its role reserves for other services, and a machines service
/// that does not answer within its clock are all the node out of reach.
pub async fn node_shell(units: &Units, name: String, clocks: &Clocks) -> Result<NodeShell, NodeError> {
  let service_within = clocks.node_answer;
  let silent = || {
    unreachable(format!(
      "the machines service did not answer for {name} within {}",
      span(service_within)
    ))
  };
  let target = clocks
    .within(service_within, units.machines.target(name.clone()))
    .await
    .ok_or_else(silent)?
    .map_err(|why| unreachable(format!("there is no reachable node called {name}: {why}")))?;

  if let Some(role) =
    target.role.as_deref().filter(|role| !role.split('+').any(|service| service == SERVICE))
  {
    return Err(unreachable(format!("{name} is reserved for {role} and carries no {SERVICE}")));
  }

  let reached = match target.reach {
    Reach::Hub {
      hub_url,
      token_file,
      agent,
    } => Reached::Hub(HubTarget {
      hub_url,
      agent,
      token_file,
    }),
    Reach::Ssh {
      host, port, shell, ..
    } if shell.as_deref() == Some("powershell") => Reached::PowerShell(format!("{host}:{port}")),
    Reach::Ssh { host, .. } => {
      let args = clocks
        .within(service_within, units.machines.login(name.clone()))
        .await
        .ok_or_else(silent)?
        .map_err(|why| unreachable(why.to_string()))?
        .ok_or_else(|| unreachable(format!("{name} has no SSH route")))?;

      Reached::Ssh { args, host }
    }
  };

  Ok(NodeShell {
    reached,
    clocks: clocks.clone(),
  })
}

// The folder a call's files stand in on the node, as a line of the node's shell.
fn call_folder() -> String {
  format!(r#"d="$HOME/{PLACE}/spoken""#)
}

// Starts curl as the asker of the speech server at `url`, apart from the call, in a process group of its own whose id
// it writes beside the call's files before it asks, then follows its answer. The call's lock is taken before any of
// its files is written, and the asker holds it from before this returns until it has written its exit, so the moment
// it lets go is the moment its answer is there. The node's own token is handed to curl on its standard input, the
// call's `.in` sent where the call has a `body`, the answer's headers into `.head` and its body into `.out`, which
// grows as the speech server speaks. A call that ends with one of the curl exits `again_on` before the server answered
// it with a status is made again each second for `restart`.
fn start_command(
  id: &str,
  method: &str,
  url: &str,
  body: Option<&str>,
  staged: bool,
  clocks: &Clocks,
  again_on: &[u8],
) -> String {
  let send = body
    .map(|kind| format!(r#" -H "Content-Type: {kind}" --data-binary @"$1/$2.in""#))
    .unwrap_or_default();
  // curl counts its stall in whole seconds, and reads none as no bound.
  let still = clocks.speech_answer.as_secs_f64().ceil().max(1.0);
  let again = clocks.server_restart.as_secs_f64().ceil();
  let codes = again_on.iter().map(u8::to_string).collect::<Vec<_>>().join(" ");
  let curl = format!(
    r#"printf "header = \"Authorization: Bearer %s\"\n" "$t" | curl -sSN -K - -X {method}{send} --connect-timeout {still} --speed-limit 1 --speed-time {still} -D "$1/$2.head" -o "$1/$2.out" "$3""#,
  );
  let asker = format!(
    r#"{{ t=$(cat "$HOME/{SPEECH_TOKEN}") && end=$(( $(date +%s) + {again} )) && while :; do {curl}; e=$?; case " {codes} " in *" $e "*) ;; *) break ;; esac; grep -q "^HTTP/[0-9.]* [2-9]" "$1/$2.head" 2>/dev/null && break; [ "$(date +%s)" -lt "$end" ] || break; sleep 1; done && (exit $e); }} 2> "$1/$2.err""#,
  );
  let words = format!(" {} {}", shell_word(id), shell_word(url));

  // A body that went up as a file stands there already, and nothing is read over it.
  let take = if staged { ":".to_owned() } else { format!(r#"cat > "$d/{id}.in" || exit 3"#) };

  [
    call_folder(),
    r#"mkdir -p "$d" && chmod 700 "$d" || exit 3"#.to_owned(),
    SWEEP.to_owned(),
    "umask 077".to_owned(),
    format!(r#"exec 9> "$d/{id}.lock" && flock -n 9 || exit 3"#),
    take,
    format!(
      r#"setsid sh -c 'echo $$ > "$1/$2.pid"; {asker}; echo $? > "$1/$2.code"' sh "$d"{words} < /dev/null > /dev/null 2>&1 &"#
    ),
    "exec 9>&-".to_owned(),
    follow_lines(id, 0),
  ]
  .join("\n")
}

// Follows a started call from the byte `from` of its body for a few seconds, a line for each thing the node learns,
// and ends with the one line that says why it stopped. A line is `T`, the speech server's own `Speech-Timing`; `B`,
// when the node last wrote them (Unix ms) and the next bytes of a 2xx answer's body in base64, no more than
// `SLICE_BYTES` in one command; and then `E`, the asker's exit, the answer's status (`000` where there is none) and
// curl's complaint or the start of a body that is not a 2xx; `W`, the time is up with the call going on; or `G`, the
// asker ended without writing its exit. Once a 2xx answer's head is whole, only the body's size and the asker's exit
// are looked at, often, since each look is a wait the listener hears.
fn follow_lines(id: &str, from: u64) -> String {
  [
    format!(r#"c="$d/"{}"#, shell_word(id)),
    format!("off={from}; sent=0; end=$(( $(date +%s) + {FOLLOW_SECONDS} ))"),
    "s=; whole=; pause=0.05; turns=0".to_owned(),
    "while :; do".to_owned(),
    r#"  [ -e "$c.lock" ] || { echo G; exit 0; }"#.to_owned(),
    r#"  fin=0; [ -f "$c.code" ] && fin=1"#.to_owned(),
    // The size is read before the head: a body that has bytes has its head behind it.
    r#"  at=$(stat -c '%s %.3Y' "$c.out" 2>/dev/null); size=${at%% *}; size=${size:-0}; at=${at#* }"#.to_owned(),
    r#"  if [ -z "$whole" ]; then"#.to_owned(),
    r#"    s=$(awk '/^HTTP/ && $2 != 100 {s=$2} END {print s}' "$c.head" 2>/dev/null)"#.to_owned(),
    r#"    case $s in [0-9][0-9][0-9]) ;; *) s= ;; esac"#.to_owned(),
    r#"    if [ -n "$s" ]; then"#.to_owned(),
    r#"      t=$(grep -i -m1 '^speech-timing:' "$c.head" | cut -d: -f2- | tr -d '\r'); [ -n "$t" ] && echo "T $t""#
      .to_owned(),
    r#"      case $s in 2??) [ "$size" -gt 0 ] && { whole=1; pause=0.01; } ;; esac"#.to_owned(),
    "    fi".to_owned(),
    "  fi".to_owned(),
    r#"  case $s in 2??)"#.to_owned(),
    r#"    while [ "$off" -lt "$size" ]; do"#.to_owned(),
    format!(r#"      [ "$sent" -ge {SLICE_BYTES} ] && {{ echo W; exit 0; }}"#),
    format!(r#"      n=$((size - off)); [ "$n" -gt {LINE_BYTES} ] && n={LINE_BYTES}"#),
    r#"      printf 'B %s%s ' "${at%.*}" "${at#*.}"; tail -c +$((off + 1)) "$c.out" | head -c "$n" | base64 -w0; echo"#
      .to_owned(),
    r#"      off=$((off + n)); sent=$((sent + n))"#.to_owned(),
    "    done ;;".to_owned(),
    "  esac".to_owned(),
    r#"  if [ $fin = 1 ]; then"#.to_owned(),
    r#"    e=$(cat "$c.code")"#.to_owned(),
    r#"    if [ "$e" != 0 ]; then echo "E $e ${s:-000} $(tail -c 300 "$c.err" | tr '\n' ' ')""#.to_owned(),
    r#"    else case $s in 2??) echo "E 0 $s" ;; *) echo "E 0 ${s:-000} $(head -c 300 "$c.out" | tr '\n' ' ')" ;; esac; fi"#
      .to_owned(),
    "    exit 0".to_owned(),
    "  fi".to_owned(),
    // The lock is tried first, since the asker writes its exit before letting go; and on a descriptor opened to read,
    // since flock on a path makes the file again after the call was removed.
    r#"  turns=$((turns + 1))"#.to_owned(),
    r#"  if [ "$turns" -ge 5 ]; then"#.to_owned(),
    r#"    turns=0"#.to_owned(),
    r#"    if { flock -n -s 8; } 2>/dev/null 8< "$c.lock" && [ ! -f "$c.code" ]; then echo G; exit 0; fi"#.to_owned(),
    r#"    [ "$(date +%s)" -ge "$end" ] && { echo W; exit 0; }"#.to_owned(),
    "  fi".to_owned(),
    r#"  sleep "$pause""#.to_owned(),
    "done".to_owned(),
  ]
  .join("\n")
}

// The command that takes a started call up again at the byte `from` of its body.
fn follow_command(id: &str, from: u64) -> String {
  [call_folder(), follow_lines(id, from)].join("\n")
}

// Ends a call on the node: where `asker` holds, the asker's process group is ended first, so the server sees its line
// let go; then every file of the call is removed.
fn end_command(id: &str, asker: bool) -> String {
  let id = shell_word(id);
  let mut lines = vec![call_folder()];

  if asker {
    lines.push(format!(r#"[ -f "$d/"{id}.pid ] && kill -TERM -- -"$(cat "$d/"{id}.pid)" 2>/dev/null"#));
  }

  lines.push(format!(r#"rm -f "$d/"{id}.*"#));
  lines.join("\n")
}

// One call on a node, ended there as it is let go of, on a task of its own, since no answer waits on that: its files
// are removed, and where its asker had not ended by itself, the asker's process group is ended first.
struct Call {
  shell: NodeShell,
  id: String,
  ended: bool,
}

impl Call {
  fn new(shell: &NodeShell) -> Self {
    Self {
      shell: shell.clone(),
      id: format!("{:x}-{:08x}", now_ms(), rand::random::<u32>()),
      ended: false,
    }
  }

  // The asker ended by itself: only its files are left to remove.
  fn end(mut self) {
    self.ended = true;
  }
}

impl Drop for Call {
  fn drop(&mut self) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
      return;
    };
    let shell = self.shell.clone();
    let command = end_command(&self.id, !self.ended);

    runtime.spawn(async move {
      let _ = shell.run(&command, None).await;
    });
  }
}

/// One thing a call of the speech server on its node came to say.
#[derive(Debug, PartialEq, Eq)]
pub enum Piece {
  /// The speech server's own `Speech-Timing` header, as it wrote it.
  Timing(String),
  /// The next bytes of a 2xx answer's body, and when the node last wrote them (Unix ms), where it said.
  Data(Vec<u8>, Option<u64>),
  /// An answer that is not a 2xx: its status and the start of its body. It ends the call.
  Refused { status: u16, said: String },
}

/// The pieces of a call as the node says them; an `Err` ends the call, and a closed stream with no `Err` is its end.
pub type Pieces = mpsc::UnboundedReceiver<Result<Piece, String>>;

// What one line a following command wrote says.
enum Said {
  Piece(Piece),
  Ended {
    code: String,
    status: String,
    text: String,
  },
  Waiting,
  Gone,
}

fn said(line: &str) -> Option<Said> {
  let (tag, rest) = line.split_once(' ').unwrap_or((line, ""));

  match tag {
    "T" => Some(Said::Piece(Piece::Timing(rest.trim().to_owned()))),
    "B" => {
      let (written, bytes) = rest.split_once(' ')?;

      STANDARD
        .decode(bytes.trim())
        .ok()
        .map(|bytes| Said::Piece(Piece::Data(bytes, written.parse().ok())))
    }
    "E" => {
      let mut words = rest.splitn(3, ' ');

      Some(Said::Ended {
        code: words.next()?.to_owned(),
        status: words.next()?.to_owned(),
        text: words.next().unwrap_or_default().trim().to_owned(),
      })
    }
    "W" => Some(Said::Waiting),
    "G" => Some(Said::Gone),
    _ => None,
  }
}

/// The body of a call of the speech server: its content type and its bytes.
pub struct Sent {
  pub kind: &'static str,
  pub bytes: Vec<u8>,
}

impl Sent {
  pub fn json(body: &serde_json::Value) -> Self {
    Self {
      kind: "application/json",
      bytes: body.to_string().into_bytes(),
    }
  }
}

/// One call of the speech server on its node, made there by curl under the node's own copy of the token, and its
/// answer read as the server writes it, however long, failing once it says nothing for the speech answer's clock.
/// The call is ended on the node as its pieces are let go of, however far it had come. One that ends with a curl exit of
/// `again_on` before any answer is asked again until the restart's clock runs out. A lost connection to the node is
/// taken up again within that clock, and a call with any `again_on` whose asker is gone is made once more, handing on
/// only what was not handed on yet (`rejoined`).
pub fn speech_stream(
  shell: &NodeShell,
  method: &str,
  url: &str,
  body: Option<Sent>,
  again_on: &'static [u8],
) -> Pieces {
  let (sender, pieces) = mpsc::unbounded_channel();
  let shell = shell.clone();
  let method = method.to_owned();
  let url = url.to_owned();
  tokio::spawn(async move {
    let bound = shell.clocks.speech_answer;
    let heard = Mutex::new(shell.clocks.now());
    let request = Request {
      method: &method,
      url: &url,
      body: body.as_ref(),
      again_on,
    };
    let relayed = Relay {
      shell: &shell,
      request,
      sender: &sender,
      heard: &heard,
      sound: Rejoined::default(),
      timed: false,
      lost: None,
    }
    .run();
    let since = || *heard.lock().unwrap_or_else(PoisonError::into_inner);
    let failure = match unless_silent(&shell.clocks, bound, since, relayed).await {
      Some(Ok(())) => return,
      Some(Err(why)) => why,
      None => format!("it said nothing for {}", span(bound)),
    };

    let _ = sender.send(Err(failure));
  });

  pieces
}

// What `work` comes to, or nothing where `bound` passes since the moment `heard` answers, which may move on.
pub(crate) async fn unless_silent<T>(
  clocks: &Clocks,
  bound: Duration,
  heard: impl Fn() -> Instant,
  work: impl Future<Output = T>,
) -> Option<T> {
  let due = || heard() + bound;
  let mut work = std::pin::pin!(work);

  loop {
    tokio::select! {
      done = &mut work => return Some(done),
      () = clocks.until(due()) => {
        if clocks.now() >= due() {
          return None;
        }
      }
    }
  }
}

// What one call of the speech server is asked with.
struct Request<'a> {
  method: &'a str,
  url: &'a str,
  body: Option<&'a Sent>,
  again_on: &'a [u8],
}

// How one call on the node came to its end.
enum Followed {
  Done,
  /// The listener has gone, so the call is ended on the node with its asker.
  LetGo,
  /// Its asker is not there and wrote no end.
  Gone,
}

// A call of the speech server as its listener has it, across the commands and the calls on the node that carry it.
struct Relay<'a> {
  shell: &'a NodeShell,
  request: Request<'a>,
  sender: &'a mpsc::UnboundedSender<Result<Piece, String>>,
  heard: &'a Mutex<Instant>,
  sound: Rejoined,
  timed: bool,
  // Since when the connection to the node has been lost.
  lost: Option<Instant>,
}

impl Relay<'_> {
  // The call made on the node, and made once more where its asker is gone and it may be asked again.
  async fn run(mut self) -> Result<(), String> {
    let mut remade = false;

    loop {
      let call = Call::new(self.shell);

      match self.follow(&call).await? {
        Followed::Done => {
          call.end();

          return Ok(());
        }
        Followed::LetGo => return Ok(()),
        Followed::Gone if remade || self.request.again_on.is_empty() => {
          return Err("curl on the node ended without writing its end".to_owned());
        }
        Followed::Gone => {
          eprintln!("voice: a call's asker on the node is gone; the call is made again");
          remade = true;
          self.sound.restart();
        }
      }
    }
  }

  // One call started and followed, a command at a time, until its asker's end is told or the listener has gone.
  async fn follow(&mut self, call: &Call) -> Result<Followed, String> {
    let Request {
      method,
      url,
      body,
      again_on,
    } = self.request;
    let large = body.filter(|body| !self.shell.carries(&body.bytes));
    let kind = body.map(|body| body.kind);
    let mut command =
      start_command(&call.id, method, url, kind, large.is_some(), &self.shell.clocks, again_on);
    let mut input = body.filter(|_| large.is_none()).map(|body| body.bytes.as_slice());
    let mut offset = 0_u64;
    let mut following = false;

    if let Some(body) = large {
      let staged = tokio::select! {
        () = self.sender.closed() => return Ok(Followed::LetGo),
        staged = self.shell.stage(&call.id, &body.bytes) => staged,
      };

      match staged {
        Ok(()) => {}
        Err(Broken::Lost(why)) if !again_on.is_empty() => {
          if !self.wait_out(why).await? {
            return Ok(Followed::LetGo);
          }

          (command, input, following) = (follow_command(&call.id, 0), None, true);
        }
        Err(broken) => return Err(broken.why()),
      }
    }

    loop {
      let shell = self.shell;
      let sender = self.sender;
      let mut stopped: Option<Said> = None;
      let mut broken_sound = None;
      let mut on_line = |line: &str| {
        let Some(said) = said(line) else {
          return;
        };

        if self.lost.take().is_some() {
          eprintln!("voice: the connection to a voice node is back; its call is followed on");
        }

        match said {
          Said::Piece(Piece::Data(bytes, written)) => {
            offset += bytes.len() as u64;
            *self.heard.lock().unwrap_or_else(PoisonError::into_inner) = shell.clocks.now();

            match self.sound.take(&bytes) {
              Ok(fresh) if !fresh.is_empty() => {
                let _ = sender.send(Ok(Piece::Data(fresh, written)));
              }
              Ok(_) => {}
              Err(why) => broken_sound = Some(why),
            }
          }
          Said::Piece(Piece::Timing(_)) if self.timed => {}
          Said::Piece(piece) => {
            self.timed = true;

            let _ = sender.send(Ok(piece));
          }
          stop => stopped = Some(stop),
        }
      };
      let slice = shell.run_lines(&command, input, &mut on_line);
      let ran = tokio::select! {
        () = sender.closed() => return Ok(Followed::LetGo),
        ran = slice => ran,
      };

      if let Some(why) = broken_sound {
        return Err(why.to_string());
      }

      let lost = match (ran, stopped) {
        (Ok(_), Some(Said::Ended { code, status, text })) => {
          self.ended(&code, &status, text)?;

          return Ok(Followed::Done);
        }
        (Ok(_), Some(Said::Gone)) => return Ok(Followed::Gone),
        (Ok(_), Some(_)) => None,
        (Ok(ran), None) => {
          let why = format!("the command on the node said no more: {}", tail(ran.stderr.trim(), 300));

          if !following {
            return Err(why);
          }

          Some(why)
        }
        // A call that may not be asked again is not waited for before the node ever answered it.
        (Err(Broken::Lost(why)), _) if following || !again_on.is_empty() => Some(why),
        (Err(broken), _) => return Err(broken.why()),
      };

      if let Some(why) = lost
        && !self.wait_out(why).await?
      {
        return Ok(Followed::LetGo);
      }

      (command, input, following) = (follow_command(&call.id, offset), None, true);
    }
  }

  // One wait for a lost connection: false where the listener has gone meanwhile, and the loss's reason as the failure
  // once it has lasted the restart's clock.
  async fn wait_out(&mut self, why: String) -> Result<bool, String> {
    let now = self.shell.clocks.now();
    let since = *self.lost.get_or_insert(now);

    if now - since >= self.shell.clocks.server_restart {
      return Err(why);
    }

    tokio::select! {
      () = self.sender.closed() => Ok(false),
      () = self.shell.clocks.until(now + RECONNECT_EVERY) => Ok(true),
    }
  }

  // The asker's end as the node told it.
  fn ended(&self, code: &str, status: &str, text: String) -> Result<(), String> {
    if code != "0" {
      return Err(format!("curl on the node ended {code}: {text}"));
    }

    let status: u16 = status.parse().map_err(|_| format!("the node said the status {status:?}"))?;

    if (200..300).contains(&status) {
      return self.sound.end().map_err(|why| why.to_string());
    }

    // A refusal after sound was handed on breaks that sound off.
    if !self.sound.is_empty() {
      return Err(format!("the speech server answered {status} to the call made again"));
    }

    let _ = self.sender.send(Ok(Piece::Refused { status, said: text }));

    Ok(())
  }
}

/// One call of the speech server on its node, its whole answer carried back: the status, with the whole body where
/// it is a 2xx and the start of it where it is not. A call silent for the speech answer's clock fails; how long it may
/// take as a whole is its caller's to bound. A call let go of is ended on the node.
pub async fn speech_on_node(
  shell: &NodeShell,
  method: &str,
  url: &str,
  body: Option<Sent>,
  again_on: &'static [u8],
) -> Result<(u16, Vec<u8>), String> {
  let mut pieces = speech_stream(shell, method, url, body, again_on);
  let mut sound = Vec::new();

  while let Some(piece) = pieces.recv().await {
    match piece? {
      Piece::Data(bytes, _) => sound.extend_from_slice(&bytes),
      Piece::Refused { status, said } => return Ok((status, said.into_bytes())),
      Piece::Timing(_) => {}
    }
  }

  Ok((200, sound))
}
