//! The voice name table kept as data (`docs/voice-plan.md`, 「How names are said」): the packs' names are read
//! beneath the table's rows, an earlier release's two columns are carried over by language, and the routes list, set
//! and remove rows and show what the conversion makes of a line.

use axum::http::StatusCode;
use bmo_voice::languages::Languages;
use bmo_voice::script::reading::Language;
use bmo_voice::store::voices::{self, VoiceName};
use sea_orm::ConnectionTrait;
use serde_json::json;

use super::scratch::Scratch;
use super::spoken_words::{call, engine};

const NAME_READINGS_SQL: &str = include_str!("../src/store/migration/name_readings.sql");

fn said<'a>(names: &'a [VoiceName], written: &str, language: &str) -> Option<&'a str> {
  let language = Language::parse(language).expect("a language");

  names
    .iter()
    .find(|name| name.written.eq_ignore_ascii_case(written))
    .map(|name| name.reading(language))
}

#[test]
fn the_table_stands_over_the_packs_names_language_by_language_whatever_the_case() {
  let rows = vec![
    VoiceName::of("github", &[("ko", "기트허브"), ("de", "Githab")]),
    VoiceName::of("ahas", &[("ko", "")]),
  ];
  let names = Languages::shipped().names(rows);

  assert_eq!(said(&names, "GitHub", "ko"), Some("기트허브"));
  assert_eq!(said(&names, "GitHub", "de"), Some("Githab"));
  assert_eq!(said(&names, "ahas", "ko"), Some(""), "an empty reading keeps the spelling as written");
  assert_eq!(said(&names, "BMO", "en"), Some("Beemo"));
  assert_eq!(names.iter().filter(|name| name.written.eq_ignore_ascii_case("github")).count(), 1);
}

#[tokio::test]
async fn an_earlier_releases_names_are_carried_over_and_a_removed_seed_stays_as_written() {
  let scratch = Scratch::new().await;
  let db = bmo_voice::store::connect(&scratch.address(), 2).await.unwrap();

  bmo_voice::store::migrate(&db).await.unwrap();
  db.execute_unprepared(
    r#"DROP TABLE "voice_name_readings";
       INSERT INTO "voice_names" ("written", "ko", "en", "set_at") VALUES ('git', '깃', '', 1), ('own', '오운', 'Own', 1);
       INSERT INTO "voice_name_seeds" ("written", "seeded_at") VALUES ('git', 1), ('Nuxt', 1)"#,
  )
  .await
  .unwrap();
  db.execute_unprepared(NAME_READINGS_SQL).await.unwrap();

  let names = Languages::shipped().names(voices::said_names(&db).await.unwrap());

  assert_eq!(said(&names, "git", "ko"), Some("깃"));
  assert_eq!(said(&names, "git", "en"), Some(""));
  assert_eq!(said(&names, "own", "en"), Some("Own"));
  assert_eq!(said(&names, "Nuxt", "ko"), Some(""), "a seed the owner had removed does not come back");

  let listed = voices::said_names_after(&db, None, 10).await.unwrap();

  assert_eq!(listed.iter().map(|name| name.written.as_str()).collect::<Vec<_>>(), ["git", "own"]);
}

#[tokio::test]
async fn the_routes_list_set_and_remove_a_row_by_the_rules_the_script_holds() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  let (status, row) =
    call(&engine, "PUT", "/voice-names/Qwen", Some(json!({ "readings": { "ko": "큐웬" } }))).await;
  assert_eq!(status, StatusCode::OK, "{row}");
  assert_eq!(row, json!({ "written": "Qwen", "readings": { "ko": "큐웬" } }));

  let (status, row) = call(
    &engine,
    "PUT",
    "/voice-names/qwen",
    Some(json!({ "readings": { "ko": "퀜", "en": "Kwen", "de": "Kwen" } })),
  )
  .await;
  assert_eq!(status, StatusCode::OK, "{row}");
  assert_eq!(
    row,
    json!({ "written": "Qwen", "readings": { "ko": "퀜", "en": "Kwen", "de": "Kwen" } }),
    "a row is written over whatever its case"
  );

  let (status, page) = call(&engine, "GET", "/voice-names", None).await;
  assert_eq!(status, StatusCode::OK, "{page}");
  assert_eq!(
    page,
    json!({ "items": [{ "written": "Qwen", "readings": { "ko": "퀜", "en": "Kwen", "de": "Kwen" } }], "more": false })
  );

  for (body, said) in [
    (json!({ "ko": "Qwen" }), "roman letters"),
    (json!({ "ko": "퀜", "en": "퀜" }), "without Hangul"),
    (json!({ "Korean": "퀜" }), "language code"),
    (json!({ "ko": "" }), "no reading in any language"),
  ] {
    let (status, refused) =
      call(&engine, "PUT", "/voice-names/Other", Some(json!({ "readings": body }))).await;

    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(refused["code"], "refused-reading");
    assert!(refused["error"].as_str().unwrap().contains(said), "{refused}");
  }

  assert_eq!(call(&engine, "DELETE", "/voice-names/QWEN", None).await.0, StatusCode::NO_CONTENT);

  let (status, refused) = call(&engine, "DELETE", "/voice-names/Qwen", None).await;
  assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");

  let (_, page) = call(&engine, "GET", "/voice-names", None).await;
  assert_eq!(page["items"], json!([]));
}

#[tokio::test]
async fn the_list_is_paged_by_spelling() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  for written in ["alpha", "beta", "gamma"] {
    call(
      &engine,
      "PUT",
      &format!("/voice-names/{written}"),
      Some(json!({ "readings": { "ko": "가" } })),
    )
    .await;
  }

  let (_, page) = call(&engine, "GET", "/voice-names?limit=2", None).await;
  assert_eq!(page["more"], true);
  assert_eq!(page["items"].as_array().unwrap().len(), 2);

  let (_, page) = call(&engine, "GET", "/voice-names?after=beta", None).await;
  assert_eq!(
    page,
    json!({ "items": [{ "written": "gamma", "readings": { "ko": "가" } }], "more": false })
  );
}

#[tokio::test]
async fn the_conversion_route_shows_what_is_changed_what_is_left_and_what_would_be_said() {
  let scratch = Scratch::new().await;
  let engine = engine(&scratch).await;

  call(
    &engine,
    "PUT",
    "/voice-names/BMO",
    Some(json!({ "readings": { "ko": "비모", "en": "Beemo" } })),
  )
  .await;

  let line = "BMO가 PR을 올렸고 Qwen 모델을 썼어요";
  let (status, made) = call(&engine, "POST", "/spoken-conversions", Some(json!({ "text": line }))).await;

  assert_eq!(status, StatusCode::OK, "{made}");
  assert_eq!(made["language"], "ko");
  assert_eq!(made["converted"], "비모가 피알을 올렸고 Qwen 모델을 썼어요");
  assert_eq!(
    made["spoken"], made["converted"],
    "no spoken words given: the conversion's own are said"
  );
  assert_eq!(made["left"], json!([{ "written": "Qwen", "reason": "no_rule", "unread": true }]));
  assert!(
    made["changed"]
      .as_array()
      .unwrap()
      .iter()
      .any(|change| change["written"] == "PR" && change["rule"] == "letters")
  );
  assert!(made["found"].as_str().is_some_and(|found| found.contains("Qwen")), "{made}");

  let (status, again) = call(
    &engine,
    "POST",
    "/spoken-conversions",
    Some(json!({ "text": line, "spoken": "비모가 피알을 올렸고 퀜 모델을 썼어요" })),
  )
  .await;

  assert_eq!(status, StatusCode::OK, "{again}");
  assert_eq!(again["spoken"], "비모가 피알을 올렸고 퀜 모델을 썼어요");

  let (status, refused) = call(
    &engine,
    "POST",
    "/spoken-conversions",
    Some(json!({ "text": line, "spoken": "비엠오가 피알을 올렸고 퀜 모델을 썼어요" })),
  )
  .await;

  assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
  assert_eq!(refused["code"], "unconverted-run");

  let (status, refused) = call(
    &engine,
    "POST",
    "/spoken-conversions",
    Some(json!({ "text": line, "language": "french" })),
  )
  .await;
  assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

  let text = "## 점검 결과\n\n백업 끝났어. 확인해 주세요! 이건 로그가 아니다. 결과를 보냅니다.\n\
              자세한 건 https://example.test/log 봐.";
  let (_, made) = call(&engine, "POST", "/spoken-conversions", Some(json!({ "text": text }))).await;

  assert_eq!(
    made["closings"],
    json!([
      { "word": "끝났어", "polite": false },
      { "word": "주세요", "polite": true },
      { "word": "아니다", "polite": false },
      { "word": "보냅니다", "polite": true },
      { "word": "봐", "polite": false },
    ]),
    "the sentences the text itself writes, with nothing for its heading or for what is said of its address"
  );

  let english = json!({ "text": "The backup finished." });
  let (_, made) = call(&engine, "POST", "/spoken-conversions", Some(english)).await;

  assert_eq!(made["closings"], json!([]));
}
