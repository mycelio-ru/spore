//! HTTP/1.1 WebSocket handshakes and bounded, full-duplex sessions.
use anyhow::{Result, anyhow, ensure};
use axum::http::{
    HeaderMap, HeaderName, Method, Request, Response, StatusCode, Version, header::*,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::TokioIo;
use std::{
    future::{Future, pending},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Mutex, Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    time::timeout,
};
pub use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Error,
        error::ProtocolError,
        handshake::derive_accept_key,
        protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
    },
};

pub(crate) fn token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|v| v.trim().eq_ignore_ascii_case(token))
}

pub fn requested(method: &Method, headers: &HeaderMap) -> bool {
    method == Method::GET
        && (token(headers, UPGRADE, "websocket") || headers.contains_key(SEC_WEBSOCKET_KEY))
}

pub struct Upgrade {
    response: Response<()>,
    io: OnUpgrade,
    permit: OwnedSemaphorePermit,
    limit: usize,
    drain: watch::Receiver<()>,
}

impl Upgrade {
    pub fn prepare<B>(
        req: &mut Request<B>,
        slots: &Arc<Semaphore>,
        limit: usize,
    ) -> Result<Self, StatusCode> {
        let headers = req.headers();
        let bad = StatusCode::BAD_REQUEST;
        if req.method() != Method::GET
            || req.version() != Version::HTTP_11
            || !token(headers, CONNECTION, "upgrade")
            || !token(headers, UPGRADE, "websocket")
            || headers.get_all(SEC_WEBSOCKET_VERSION).iter().count() != 1
            || headers.get_all(HOST).iter().count() != 1
            || !headers
                .get(HOST)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|host| {
                    !host.contains('@') && host.parse::<axum::http::uri::Authority>().is_ok()
                })
        {
            return Err(bad);
        }
        if headers[SEC_WEBSOCKET_VERSION] != "13" {
            return Err(StatusCode::UPGRADE_REQUIRED);
        }
        let mut keys = headers.get_all(SEC_WEBSOCKET_KEY).iter();
        let key = keys.next().ok_or(bad)?.as_bytes();
        if keys.next().is_some()
            || key.len() != 24
            || STANDARD.decode_slice(key, &mut [0; 18]) != Ok(16)
        {
            return Err(bad);
        }
        let response = Response::builder()
            .status(StatusCode::SWITCHING_PROTOCOLS)
            .header(CONNECTION, "Upgrade")
            .header(UPGRADE, "websocket")
            .header(SEC_WEBSOCKET_ACCEPT, derive_accept_key(key))
            .body(())
            .expect("valid handshake");
        let drain = req
            .extensions()
            .get::<watch::Receiver<()>>()
            .ok_or(StatusCode::INTERNAL_SERVER_ERROR)?
            .clone();
        let permit = slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
        Ok(Self {
            response,
            io: hyper::upgrade::on(req),
            permit,
            limit,
            drain,
        })
    }

    pub fn accept(
        self,
        owner: watch::Receiver<()>,
    ) -> (Response<()>, impl Future<Output = Result<Arc<Session>>>) {
        let session = async move {
            Ok(Session::start(
                TokioIo::new(self.io.await?),
                Role::Server,
                self.limit,
                owner,
                Some((self.permit, self.drain)),
            )
            .await)
        };
        (self.response, session)
    }
}

type Write = (Message, oneshot::Sender<()>);
pub(crate) const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

// Holding the slot while encoding keeps duplicate payloads out of waiting JS jobs.
pub struct SendSlot<'a> {
    slot: mpsc::Permit<'a, Write>,
    limit: usize,
}

impl SendSlot<'_> {
    pub fn check_size(&self, len: usize) -> Result<()> {
        ensure!(
            len <= self.limit,
            "WebSocket message exceeds {} bytes",
            self.limit
        );
        Ok(())
    }

    pub async fn send(self, message: Message) -> Result<()> {
        ensure!(
            matches!(message, Message::Text(_) | Message::Binary(_)),
            "expected text or binary"
        );
        self.check_size(message.len())?;
        let (ack, done) = oneshot::channel();
        self.slot.send((message, ack));
        done.await
            .map_err(|_| anyhow!("WebSocket write interrupted"))
    }
}

async fn read_messages(
    source: &mut (impl Stream<Item = Result<Message, Error>> + Unpin),
    incoming: Option<&mpsc::Sender<Message>>,
    flush: &Notify,
) -> Result<bool, Error> {
    while let Some(message) = source.next().await {
        match message? {
            msg @ (Message::Text(_) | Message::Binary(_)) => {
                if let Some(tx) = incoming
                    && tx.send(msg).await.is_err()
                {
                    return Ok(false);
                }
            }
            Message::Ping(_) => flush.notify_one(),
            Message::Close(_) => return Ok(true),
            _ => {}
        }
    }
    Err(ProtocolError::ResetWithoutClosingHandshake.into())
}

async fn write_messages(
    sink: &mut (impl Sink<Message, Error = Error> + Unpin),
    outgoing: &mut mpsc::Receiver<Write>,
    flush: &Notify,
) -> Result<(), Error> {
    loop {
        tokio::select! {
            _ = flush.notified() => sink.flush().await?,
            cmd = outgoing.recv() => {
                let Some((message, ack)) = cmd else { return Ok(()); };
                sink.send(message).await?;
                let _ = ack.send(());
            }
        }
    }
}

pub struct Session {
    limit: usize,
    output: mpsc::Sender<Write>,
    input: Mutex<mpsc::Receiver<Message>>,
    closing: watch::Sender<bool>,
    end: watch::Receiver<Option<Result<(), String>>>,
}

impl Session {
    pub(crate) async fn start<S>(
        io: S,
        role: Role,
        limit: usize,
        mut owner: watch::Receiver<()>,
        server: Option<(OwnedSemaphorePermit, watch::Receiver<()>)>,
    ) -> Arc<Self>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let config = WebSocketConfig::default()
            .max_message_size(Some(limit))
            .max_frame_size(Some(limit.max(125)))
            .write_buffer_size(0)
            .max_write_buffer_size(limit.max(125).saturating_add(160));
        let stream = WebSocketStream::from_raw_socket(io, role, Some(config)).await;
        let (mut sink, mut source) = stream.split();
        let (output, mut outgoing) = mpsc::channel::<Write>(1);
        let (incoming, input) = mpsc::channel(1);
        let (closing, mut close) = watch::channel(false);
        let (ended, end) = watch::channel(None);
        tokio::spawn(async move {
            let flush = Notify::new();
            let mut server = server;
            let stopping = async {
                match &mut server {
                    Some((_, drain)) => {
                        let _ = drain.changed().await;
                    }
                    None => pending().await,
                }
            };
            let result: Result<()> = async {
                let outcome = tokio::select! {
                    biased;
                    result = read_messages(&mut source, Some(&incoming), &flush) => result,
                    _ = close.wait_for(|v| *v) => Ok(false),
                    _ = owner.changed() => Ok(false),
                    _ = stopping => Ok(false),
                    result = write_messages(&mut sink, &mut outgoing, &flush) => result.map(|()| false),
                };
                outgoing.close();
                let peer_closed = match outcome {
                    Ok(peer_closed) => peer_closed,
                    Err(error) => {
                        let code = match error {
                            Error::Capacity(_) => CloseCode::Size,
                            Error::Utf8(_) => CloseCode::Invalid,
                            Error::Protocol(_) => CloseCode::Protocol,
                            _ => return Err(error.into()),
                        };
                        let frame = CloseFrame {code, reason: "".into()};
                        let _ = timeout(CLOSE_TIMEOUT, sink.send(Message::Close(Some(frame)))).await;
                        return Err(error.into());
                    }
                };
                timeout(CLOSE_TIMEOUT, async {
                    if peer_closed {
                        // Reading Close queues its reply in tungstenite.
                        sink.flush().await?;
                    } else {
                        sink.send(Message::Close(None)).await?;
                        read_messages(&mut source, None, &flush).await?;
                    }
                    Ok::<_, Error>(())
                }).await??;
                Ok(())
            }.await;
            drop(server);
            ended.send_replace(Some(result.map_err(|e| e.to_string())));
        });
        Arc::new(Self {
            limit,
            output,
            input: Mutex::new(input),
            closing,
            end,
        })
    }

    pub async fn finished(&self) -> Result<()> {
        self.end
            .clone()
            .wait_for(|v| v.is_some())
            .await
            .map_err(|_| anyhow!("WebSocket task ended"))?
            .as_ref()
            .unwrap()
            .clone()
            .map_err(anyhow::Error::msg)
    }

    pub async fn recv(&self) -> Result<Option<Message>> {
        if let Some(msg) = self.input.lock().await.recv().await {
            return Ok(Some(msg));
        }
        self.finished().await?;
        Ok(None)
    }

    pub async fn reserve(&self) -> Result<SendSlot<'_>> {
        ensure!(!*self.closing.borrow(), "WebSocket closing");
        let slot = self
            .output
            .reserve()
            .await
            .map_err(|_| anyhow!("WebSocket closed"))?;
        Ok(SendSlot {
            slot,
            limit: self.limit,
        })
    }

    pub async fn send(&self, message: Message) -> Result<()> {
        self.reserve().await?.send(message).await
    }

    pub async fn close(&self) -> Result<()> {
        self.closing.send_replace(true);
        self.finished().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn a_slow_peer_backpressures_writes_and_disconnect_wakes_both_directions() {
        let (io, mut peer) = tokio::io::duplex(16);
        let (_owner, shutdown) = watch::channel(());
        let session = Session::start(io, Role::Server, 4096, shutdown, None).await;
        let send = || {
            let session = session.clone();
            tokio::spawn(async move { session.send(Message::binary(vec![42; 4096])).await })
        };
        let first = send();
        let mut header = vec![0; 2];
        peer.read_exact(&mut header).await.unwrap();
        assert!(!first.is_finished());
        let slot = session.reserve().await.unwrap();
        assert!(
            timeout(Duration::from_millis(20), session.reserve())
                .await
                .is_err()
        );
        drop(slot);
        let mut peer = WebSocketStream::from_partially_read(peer, header, Role::Client, None).await;
        assert_eq!(
            peer.next().await.unwrap().unwrap(),
            Message::binary(vec![42; 4096])
        );
        first.await.unwrap().unwrap();

        let blocked = send();
        peer.get_mut().read_u8().await.unwrap();
        assert!(!blocked.is_finished());
        let mut recv = Box::pin(session.recv());
        assert!(timeout(Duration::from_millis(20), &mut recv).await.is_err());
        drop(peer);
        timeout(Duration::from_secs(2), async {
            assert!(blocked.await.unwrap().is_err());
            assert!(recv.await.is_err());
        })
        .await
        .unwrap();
    }
}
