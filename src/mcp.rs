//! `bmo-voice mcp`: the harness plugin's MCP server on standard input and output (`docs/boundary-api.md`,
//! 「The harness plugin」). Each tool is a thin call of one route through the service's own client; the server
//! lists them and the OpenAPI document states them under `x-tools`, both from the one table here.

use std::future::Future;
use std::pin::Pin;

use bmo_app_mcp::{About, ClientFault, McpTool, Server};
use schemars::generate::{Contract, SchemaGenerator};
use schemars::{JsonSchema, Schema};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::client::{ClientFailure, VoiceClient};
use crate::wire::{NewScriptReading, NewSynthesis, NewTranscription, PageQuery};

/// The plugin a harness takes the voice in, and the command that starts its MCP server.
pub const PLUGIN: &str = "bmo-voice";
pub const MCP: &str = "bmo-voice mcp";

/// What a harness does first with it, which the server tells a harness when it starts.
pub const ENTRY: &str = "A harness turns text into speech with voice_synthesize in a voice voice_voices lists, \
  and reads the sound when voice_synthesis says it is done.";

/// What a tool's call came to short of the route's answer.
pub type ToolFailure = bmo_app_mcp::ToolFailure<ClientFailure>;

impl ClientFault for ClientFailure {
  fn answered(&self) -> Option<(u16, Option<(Value, &str)>)> {
    let Self::Answered { status, answer, .. } = self else {
      return None;
    };
    let error = answer.as_ref().map(|answer| (json!(answer.code), answer.error.as_str()));

    Some((*status, error))
  }
}

type Answering = Pin<Box<dyn Future<Output = Result<Value, ToolFailure>> + Send>>;
type Call = Box<dyn Fn(VoiceClient, Value) -> Answering + Send + Sync>;

/// One tool: its name, what it does, the route it calls, its input and output, and the call itself.
pub struct VoiceTool {
  pub name: &'static str,
  pub description: &'static str,
  /// The route the tool calls, as its method and path.
  pub route: &'static str,
  input: fn(&mut SchemaGenerator) -> Schema,
  output: fn(&mut SchemaGenerator) -> Schema,
  call: Call,
}

impl VoiceTool {
  /// The tool's input, its nested types referred to where `generator` keeps its definitions.
  pub fn input(&self, generator: &mut SchemaGenerator) -> Schema {
    (self.input)(generator)
  }

  /// The tool's output, referred to where `generator` keeps its definitions.
  pub fn output(&self, generator: &mut SchemaGenerator) -> Schema {
    (self.output)(generator)
  }
}

/// A tool whose input is `I` and whose answer is `O`, calling `call` with the arguments read as `I`.
fn tool<I, O, F, Answer>(
  name: &'static str,
  description: &'static str,
  route: &'static str,
  call: F,
) -> VoiceTool
where
  I: DeserializeOwned + JsonSchema,
  O: Serialize + JsonSchema,
  F: Fn(VoiceClient, I) -> Answer + Send + Sync + 'static,
  Answer: Future<Output = Result<O, ClientFailure>> + Send + 'static,
{
  VoiceTool {
    name,
    description,
    route,
    input: I::json_schema,
    output: SchemaGenerator::subschema_for::<O>,
    call: Box::new(move |client, arguments| {
      let pending =
        serde_json::from_value::<I>(arguments)
          .map(|input| call(client, input))
          .map_err(|error| {
            ToolFailure::Arguments(format!("The arguments are not the shape this tool takes: {error}."))
          });

      Box::pin(async move {
        let answer = pending?.await.map_err(ToolFailure::Client)?;

        serde_json::to_value(answer).map_err(|why| ToolFailure::Arguments(why.to_string()))
      })
    }),
  }
}

impl McpTool for VoiceTool {
  type Client = VoiceClient;

  fn name(&self) -> &'static str {
    self.name
  }

  fn description(&self) -> &'static str {
    self.description
  }

  fn input(&self, generator: &mut SchemaGenerator) -> Schema {
    (self.input)(generator)
  }

  fn output(&self, generator: &mut SchemaGenerator) -> Schema {
    (self.output)(generator)
  }

  async fn call(&self, client: &VoiceClient, arguments: Value) -> Result<Value, Value> {
    (self.call)(client.clone(), arguments).await.map_err(|failure| failure.content())
  }
}

/// A text to speak.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Speaking {
  voice_name: String,
  /// The written words: what people read of the line.
  text: String,
  /// The words the voice says, checked before they are spoken; the mechanical conversion of `text` where absent.
  #[serde(default)]
  spoken: Option<String>,
  /// The line's language, as a tag such as `ko`, `ja` or `zh-CN`; where absent, the one its written words are in, else the voice's own.
  /// Name it unless the line's writing system is that language's alone: a line in a shared one, such as Latin letters, may be taken for another language. Numbers are said in the language's words where ICU has them; code, a path or an address no rule reads is written as it sounds in `spoken`.
  #[serde(default)]
  language: Option<String>,
  #[serde(default)]
  emotion: Option<String>,
  /// A delivery instruction for the line. A speech API takes none, so it is not used.
  #[serde(default)]
  style: Option<String>,
  /// A seed for the line. A speech API takes none, so it is not used.
  #[serde(default)]
  seed: Option<i64>,
  /// The caller's key for the line: asked again while its synthesis has not failed, that synthesis answers.
  #[serde(default)]
  key: Option<String>,
}

/// One synthesis, by its id.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OneSynthesis {
  synthesis_id: i64,
}

/// One transcription, by its id.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OneTranscription {
  transcription_id: i64,
}

/// Sound files to take down in one language.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Transcribing {
  /// The code of the language spoken; the model names it where this is left out.
  #[serde(default)]
  language: Option<String>,
  files: Vec<String>,
}

/// The six tools (`docs/boundary-api.md`, 「The harness plugin」).
pub fn tools() -> Vec<VoiceTool> {
  vec![
    tool(
      "voice_voices",
      "The trained voices, each with its model and emotions.",
      "GET /voices",
      |client, asked: PageQuery| async move { client.voices(&asked).await },
    ),
    tool(
      "voice_synthesize",
      "Speak a text in a voice; the synthesis is answered at once and its sound follows.",
      "POST /syntheses",
      |client, asked: Speaking| async move {
        let synthesis = NewSynthesis {
          laughs: None,
          cries: None,
          voice_name: asked.voice_name,
          text: asked.text,
          spoken: asked.spoken,
          language: asked.language,
          emotion: asked.emotion,
          style: asked.style,
          seed: asked.seed,
          key: asked.key,
          asked_by: None,
        };

        client.create_synthesis(&synthesis).await
      },
    ),
    tool(
      "voice_synthesis",
      "One synthesis and its state.",
      "GET /syntheses/{synthesisId}",
      |client, asked: OneSynthesis| async move { client.synthesis(asked.synthesis_id).await },
    ),
    tool(
      "voice_transcribe",
      "Transcribe sound files.",
      "POST /transcriptions",
      |client, asked: Transcribing| async move {
        let transcription = NewTranscription {
          language: asked.language,
          files: asked.files,
          wait: false,
        };

        client.create_transcription(&transcription).await
      },
    ),
    tool(
      "voice_transcription",
      "One transcription and its state; once done, its text, one file's words to a line.",
      "GET /transcriptions/{transcriptionId}",
      |client, asked: OneTranscription| async move { client.transcription(asked.transcription_id).await },
    ),
    tool(
      "voice_script",
      "Read a text into a script for the ear.",
      "POST /script-readings",
      |client, asked: NewScriptReading| async move { client.read_script(&asked).await },
    ),
  ]
}

/// The MCP server, run on standard input and output until its harness closes them.
pub async fn serve(client: VoiceClient) -> Result<(), String> {
  let about = About {
    name: "bmo-voice",
    version: crate::VERSION,
    instructions: ENTRY,
    input: || Contract::Deserialize,
    output: || Contract::Deserialize,
    missing: |name| format!("There is no tool {name}."),
  };

  bmo_app_mcp::serve(Server::new(about, client, tools())).await
}
