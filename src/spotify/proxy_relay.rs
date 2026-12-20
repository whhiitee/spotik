use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::STANDARD};
use std::net::SocketAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

/// Handle to a local in-process HTTP proxy relay that injects `Proxy-Authorization: Basic`
/// for upstream proxies requiring authentication (working around `hyper_proxy2::Proxy::new`
/// ignoring URL credentials inside `librespot-core`).
pub struct LocalProxyRelay {
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl Drop for LocalProxyRelay {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl LocalProxyRelay {
    /// Starts a loopback relay only if `upstream` contains credentials.
    /// Returns `(Some(relay), relay.local_url)` if started, otherwise `(None, upstream)`.
    pub async fn start_if_needed(upstream: Url) -> Result<(Option<Self>, Url)> {
        let user = upstream.username();
        let pass = upstream.password().unwrap_or("");
        if user.is_empty() && pass.is_empty() {
            return Ok((None, upstream));
        }

        let host = upstream
            .host_str()
            .context("Upstream proxy URL missing host")?
            .to_string();
        let port = upstream
            .port_or_known_default()
            .context("Upstream proxy URL missing port")?;

        let decoded_user = urlencoding_decode(user);
        let decoded_pass = urlencoding_decode(pass);
        let token = STANDARD.encode(format!("{decoded_user}:{decoded_pass}"));
        let auth_header = format!("Proxy-Authorization: Basic {token}\r\n");
        let upstream_addr = format!("{host}:{port}");

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .context("Failed to bind local proxy relay")?;
        let addr: SocketAddr = listener.local_addr()?;
        let local_url = Url::parse(&format!("http://127.0.0.1:{}", addr.port()))?;

        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let Ok((client, _)) = accept_res else { break; };
                        let up_addr = upstream_addr.clone();
                        let auth = auth_header.clone();
                        tokio::spawn(async move {
                            let _ = handle_client(client, &up_addr, &auth).await;
                        });
                    }
                }
            }
        });

        Ok((
            Some(Self {
                shutdown_tx: Some(shutdown_tx),
            }),
            local_url,
        ))
    }
}

async fn handle_client(
    mut client: TcpStream,
    upstream_addr: &str,
    auth_header: &str,
) -> Result<()> {
    let mut header_buf = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];

    // Read until end of HTTP headers (\r\n\r\n), capping at 16 KiB.
    let header_end = loop {
        let n = client.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        header_buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_header_end(&header_buf) {
            break pos;
        }
        if header_buf.len() > 16 * 1024 {
            return Ok(());
        }
    };

    let head = String::from_utf8_lossy(&header_buf[..header_end]);
    let leftover = &header_buf[header_end + 4..];

    let mut upstream = TcpStream::connect(upstream_addr).await?;

    // Inject Proxy-Authorization header right before the blank line, stripping any existing one.
    let mut lines = head.split("\r\n");
    if let Some(request_line) = lines.next() {
        upstream.write_all(request_line.as_bytes()).await?;
        upstream.write_all(b"\r\n").await?;
        for line in lines {
            if line.is_empty()
                || line
                    .to_ascii_lowercase()
                    .starts_with("proxy-authorization:")
            {
                continue;
            }
            upstream.write_all(line.as_bytes()).await?;
            upstream.write_all(b"\r\n").await?;
        }
        upstream.write_all(auth_header.as_bytes()).await?;
        upstream.write_all(b"\r\n").await?;
    }

    if !leftover.is_empty() {
        upstream.write_all(leftover).await?;
    }

    let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
    Ok(())
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn urlencoding_decode(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={s}").as_bytes())
        .find(|(k, _)| k == "x")
        .map(|(_, v)| v.into_owned())
        .unwrap_or_else(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn relay_injects_proxy_authorization_header() {
        let mock_upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_upstream.local_addr().unwrap();

        let server_task = tokio::spawn(async move {
            let (mut sock, _) = mock_upstream.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            sock.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await
                .unwrap();
            req
        });

        let upstream_url =
            Url::parse(&format!("http://alice:secret@127.0.0.1:{}", mock_addr.port())).unwrap();
        let (relay, local_url) = LocalProxyRelay::start_if_needed(upstream_url).await.unwrap();
        assert!(relay.is_some());

        let mut client = TcpStream::connect((
            local_url.host_str().unwrap(),
            local_url.port().unwrap(),
        ))
        .await
        .unwrap();
        client
            .write_all(b"CONNECT apresolve.spotify.com:443 HTTP/1.1\r\nHost: apresolve.spotify.com:443\r\n\r\n")
            .await
            .unwrap();

        let mut resp = [0u8; 128];
        let n = client.read(&mut resp).await.unwrap();
        assert!(String::from_utf8_lossy(&resp[..n]).starts_with("HTTP/1.1 200"));

        let received = server_task.await.unwrap();
        let expected_b64 = STANDARD.encode("alice:secret");
        assert!(
            received.contains(&format!("Proxy-Authorization: Basic {expected_b64}")),
            "expected injected Proxy-Authorization header, got:\n{received}"
        );
    }
}
