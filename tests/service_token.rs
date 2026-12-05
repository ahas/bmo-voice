//! The service's bearer (`docs/boundary-api.md`): the installer's `voice.service` token is taken in the form it was
//! written in before the `sk-bmo-` prefix, bare hex, and in the form it is written in now.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use bmo_voice::context::Clocks;
use bmo_voice::http::{Served, router};
use tower::ServiceExt;

use super::briefings::served_with;
use super::scratch::Scratch;

#[tokio::test]
async fn the_service_token_is_taken_bare_or_with_the_sk_bmo_prefix() {
  let scratch = Scratch::new().await;
  let served = served_with(&scratch, None, None, Clocks::default()).await;
  let bare = "ab".repeat(32);

  for token in [bare.clone(), format!("sk-bmo-{bare}")] {
    let served = Served {
      token: Some(Arc::new(token.clone())),
      ..served.clone()
    };
    let request = Request::builder()
      .uri("/health")
      .header("authorization", format!("Bearer {token}"))
      .body(Body::empty())
      .expect("a request");
    let answer = router(served).oneshot(request).await.expect("an answer");

    assert_eq!(answer.status(), StatusCode::OK, "{token}");
  }
}
