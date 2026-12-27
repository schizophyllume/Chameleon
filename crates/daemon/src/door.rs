//! An address on this computer that an agent's own programs can use the user's keys through.
//! What's sent to it goes on to the key's site, with the key added.

use crate::now;
use chameleon_core::files::invalid;
use chameleon_core::profile::Home;
use chameleon_core::userkeys::{self, Call};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response, server::conn::http1};
use hyper_util::rt::TokioIo;
use sha2::{Digest, Sha256};
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::sync::Arc;
use tokio::net::TcpListener;

const MOST: usize = 20_000_000;
/// About the connection, not the answer.
const OURS: [&str; 5] =
    ["connection", "content-length", "transfer-encoding", "keep-alive", "content-encoding"];

pub struct Door {
    /// `http://127.0.0.1:1234/` and a word that nothing else on this computer is told, so a
    /// website in the user's browser can't get in.
    address: String,
    open: tokio::task::AbortHandle,
}

impl Door {
    pub async fn open(home: Home, agent: String) -> io::Result<Door> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let word = word();
        let address = format!("http://{}/{word}", listener.local_addr()?);
        let shared = Arc::new((home, agent, word));
        let open = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    continue;
                };
                let shared = shared.clone();
                tokio::spawn(async move {
                    let answer = service_fn(|request| answer(shared.clone(), request));
                    // Someone hanging up isn't a problem.
                    let _ =
                        http1::Builder::new().serve_connection(TokioIo::new(stream), answer).await;
                });
            }
        });
        Ok(Door { address, open: open.abort_handle() })
    }

    /// Where a key's site is, for a program.
    pub fn to(&self, key: &str) -> String {
        format!("{}/{key}", self.address)
    }
}

impl Drop for Door {
    fn drop(&mut self) {
        self.open.abort();
    }
}

/// 32 letters that can't be guessed. The hashers start from the system's own randomness.
fn word() -> String {
    let random = || RandomState::new().hash_one(now()).to_le_bytes();
    let mix = Sha256::digest([random(), random(), random(), random()].concat());
    mix[..16].iter().map(|byte| format!("{byte:02x}")).collect()
}

type Answered = Result<Response<Full<Bytes>>, hyper::http::Error>;

async fn answer(shared: Arc<(Home, String, String)>, request: Request<Incoming>) -> Answered {
    match pass_on(&shared, request).await {
        Ok(answer) => Ok(answer),
        Err(error) => Response::builder()
            .status(502)
            .header("content-type", "text/plain; charset=utf-8")
            .body(format!("Chameleon: {error}\n").into()),
    }
}

async fn pass_on(
    shared: &Arc<(Home, String, String)>,
    request: Request<Incoming>,
) -> io::Result<Response<Full<Bytes>>> {
    let (parts, body) = request.into_parts();
    let whole = parts.uri.path_and_query().map_or("", |path| path.as_str());
    let inside = whole.strip_prefix('/').and_then(|path| path.strip_prefix(shared.2.as_str()));
    let inside = inside.and_then(|path| path.strip_prefix('/'));
    let inside = inside.ok_or_else(|| invalid("that's not an address you were given"))?;
    let end = inside.find(['/', '?']).unwrap_or(inside.len());
    let (name, address) = (inside[..end].to_owned(), inside[end..].to_owned());
    let headers = parts
        .headers
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())));
    let headers = headers.collect();
    let body = Limited::new(body, MOST).collect().await.map_err(io::Error::other)?;
    let body = body.to_bytes().to_vec();
    let call = Call { method: parts.method.to_string(), address, headers, body };
    let shared = shared.clone();
    // The keyring and the vault block.
    let work = move || userkeys::send(&shared.0, &shared.1, &name, call);
    let reply = tokio::task::spawn_blocking(work).await.map_err(io::Error::other)??;
    let mut answer = Response::builder().status(reply.status);
    for (name, value) in &reply.headers {
        if !OURS.contains(&name.to_ascii_lowercase().as_str()) {
            answer = answer.header(name, value);
        }
    }
    answer.body(reply.body.into()).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_opens_for_its_own_address() {
        let folder = tempfile::tempdir().unwrap();
        let door = Door::open(Home::at(folder.path()), "fern".into()).await.unwrap();
        let get = |address: String| {
            tokio::task::spawn_blocking(move || {
                let agent = ureq::Agent::config_builder().http_status_as_error(false).build();
                let mut answer = ureq::Agent::from(agent).get(address).call().unwrap();
                (answer.status().as_u16(), answer.body_mut().read_to_string().unwrap())
            })
        };
        let (status, said) = get(format!("{}/x?a=1", door.to("POND_KEY"))).await.unwrap();
        assert_eq!((status, said.contains("no key called \"POND_KEY\"")), (502, true), "{said}");
        let root = door.address.rsplit_once('/').unwrap().0.to_owned();
        let (_, said) = get(format!("{root}/guess/POND_KEY/x")).await.unwrap();
        assert!(said.contains("not an address you were given"), "{said}");
        assert_ne!(word(), word());
    }
}
