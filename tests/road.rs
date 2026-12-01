//! The road a call to the voice service travels: its socket where one answers beside its port on
//! this machine, its address everywhere else (`docs/boundary-api.md`).

use axum::Json;
use axum::routing::get;
use bmo_voice::client::VoiceClient;
use serde_json::json;

/// A stand-in service answering its health as the road that brought the call named it.
fn road(said: &'static str) -> axum::Router {
  axum::Router::new().route(
    "/health",
    get(move || async move { Json(json!({ "ready": true, "reason": null, "version": said })) }),
  )
}

async fn version(base: &str) -> String {
  VoiceClient::new(base, None)
    .expect("the client takes the address")
    .health()
    .await
    .expect("the service answered")
    .version
}

#[tokio::test]
async fn a_call_to_the_service_with_a_socket_beside_its_port_is_answered_on_that_socket() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  let standing = bmo_app_transport::beside(&listener)
    .into_iter()
    .next()
    .expect("the socket beside the port");
  let (on_socket, held) = standing.into_parts();
  let over_address = tokio::spawn(async move { axum::serve(listener, road("address")).await });
  let over_socket = tokio::spawn(async move { axum::serve(on_socket, road("socket")).await });

  assert_eq!(version(&base).await, "socket", "the published client reached the service by its socket");

  over_address.abort();
  over_socket.abort();
  drop(held);
}

#[tokio::test]
async fn a_call_to_the_service_with_no_socket_beside_its_port_is_answered_on_its_address() {
  let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
  let base = format!("http://{}", listener.local_addr().unwrap());
  if let Some(standing) = bmo_app_transport::path_for(&base) {
    let _ = std::fs::remove_file(standing);
  }
  let over_address = tokio::spawn(async move { axum::serve(listener, road("address")).await });

  assert_eq!(version(&base).await, "address", "with no socket the address carries the call");

  over_address.abort();
}
