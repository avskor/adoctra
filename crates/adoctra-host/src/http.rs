//! The HTTP client of the diagram extension on a native host.
use adoctra_ext_diagram::{HttpClient, HttpRequest};

/// `Net::HTTP` for asciidoctor-diagram's `HttpConverter` (redirects are
/// followed; an error status is Ruby's `HTTPResponse#value` message).
pub struct DiagramHttp;

impl HttpClient for DiagramHttp {
    fn send(&self, request: &HttpRequest) -> Result<Vec<u8>, String> {
        use std::io::Read;
        let response = match &request.body {
            None => ureq::get(&request.url).call(),
            Some(body) => {
                let mut post = ureq::post(&request.url);
                if let Some(content_type) = &request.content_type {
                    post = post.set("Content-Type", content_type);
                }
                post.send_bytes(body)
            }
        };
        match response {
            Ok(response) => {
                let mut data = Vec::new();
                response
                    .into_reader()
                    .read_to_end(&mut data)
                    .map_err(|e| e.to_string())?;
                Ok(data)
            }
            Err(ureq::Error::Status(code, response)) => {
                Err(format!("{code} {:?}", response.status_text()))
            }
            Err(ureq::Error::Transport(transport)) => Err(net_http_error(&request.url, &transport)),
        }
    }
}

/// Ruby's `Net::HTTP` messages for the common transport failures.
fn net_http_error(url: &str, transport: &ureq::Transport) -> String {
    let io = std::error::Error::source(transport)
        .and_then(|source| source.downcast_ref::<std::io::Error>());
    let authority = url
        .split_once("://")
        .map(|(scheme, rest)| (scheme, rest.split('/').next().unwrap_or(rest)));
    match (transport.kind(), io.map(std::io::Error::kind), authority) {
        (
            ureq::ErrorKind::ConnectionFailed,
            Some(std::io::ErrorKind::ConnectionRefused),
            Some((scheme, authority)),
        ) => {
            let (host, port) = match authority.rsplit_once(':') {
                Some((host, port)) => (host.to_owned(), port.to_owned()),
                None => (
                    authority.to_owned(),
                    if scheme == "https" { "443" } else { "80" }.to_owned(),
                ),
            };
            format!(
                "Failed to open TCP connection to {host}:{port} (Connection refused - \
                 connect(2) for \"{host}\" port {port})"
            )
        }
        (_, Some(std::io::ErrorKind::UnexpectedEof), _) => "end of file reached".to_owned(),
        _ => transport.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    /// Serve one request with `status` and `body`; the request's head and
    /// body come back from the thread.
    fn serve(
        status: &'static str,
        body: &'static [u8],
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/render", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                let end = line == "\r\n";
                request.push_str(&line);
                if end {
                    break;
                }
            }
            let mut sent = vec![0; length];
            reader.read_exact(&mut sent).unwrap();
            request.push_str(&String::from_utf8(sent).unwrap());
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            request
        });
        (url, worker)
    }

    #[test]
    fn a_request_without_a_body_is_a_get_and_returns_the_response_bytes() {
        let (url, worker) = serve("200 OK", b"\x89PNG\x00");
        let request = HttpRequest {
            url,
            body: None,
            content_type: None,
        };
        assert_eq!(DiagramHttp.send(&request).unwrap(), b"\x89PNG\x00");
        assert!(worker
            .join()
            .unwrap()
            .starts_with("GET /render HTTP/1.1\r\n"));
    }

    #[test]
    fn a_body_is_posted_with_its_content_type() {
        let (url, worker) = serve("200 OK", b"<svg/>");
        let request = HttpRequest {
            url,
            body: Some(b"a -> b".to_vec()),
            content_type: Some("text/plain".to_owned()),
        };
        assert_eq!(DiagramHttp.send(&request).unwrap(), b"<svg/>");
        let sent = worker.join().unwrap();
        assert!(sent.starts_with("POST /render HTTP/1.1\r\n"), "{sent}");
        assert!(
            sent.to_ascii_lowercase()
                .contains("content-type: text/plain\r\n"),
            "{sent}"
        );
        assert!(sent.ends_with("\r\n\r\na -> b"), "{sent}");
    }

    #[test]
    fn an_error_status_is_rubys_response_value_message() {
        let (url, worker) = serve("400 Bad Request", b"syntax error");
        let request = HttpRequest {
            url,
            body: None,
            content_type: None,
        };
        assert_eq!(
            DiagramHttp.send(&request).unwrap_err(),
            "400 \"Bad Request\""
        );
        worker.join().unwrap();
    }

    #[test]
    fn a_refused_connection_is_rubys_net_http_message() {
        // A port that was just closed refuses the connection.
        let port = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap().port()
        };
        let request = HttpRequest {
            url: format!("http://127.0.0.1:{port}/render"),
            body: None,
            content_type: None,
        };
        assert_eq!(
            DiagramHttp.send(&request).unwrap_err(),
            format!(
                "Failed to open TCP connection to 127.0.0.1:{port} (Connection refused - \
                 connect(2) for \"127.0.0.1\" port {port})"
            )
        );
    }
}
