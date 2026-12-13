//! Send one block to the explicitly selected endpoint. Never follow redirects
//! or put document contents in URLs.
use crate::i18n::tr;
use std::{io::Read, time::Duration};
use url::Url;

pub(super) fn endpoint(input: &str) -> Result<String, &'static str> {
    let bad = tr(
        "Укажите адрес HTTP или HTTPS без логина, пароля, параметров и фрагмента.",
        "Enter an HTTP or HTTPS address without credentials, query parameters or a fragment.",
    );
    let url = Url::parse(input.trim()).map_err(|_| bad)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || input.contains(['\n', '\r', '\\'])
    {
        return Err(bad);
    }
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub(super) fn render(server: &str, kind: &str, code: &str) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_secs(12))
        .build();
    let response = agent
        .post(&format!("{server}/{kind}/png"))
        .set("Content-Type", "text/plain; charset=utf-8")
        .set("Accept", "image/png")
        .send_bytes(code.as_bytes())
        .map_err(|e| format!("Kroki — {e}"))?;
    if response.status() != 200 {
        return Err(format!("Kroki — HTTP {}", response.status()));
    }
    const MAX: u64 = 8 * 1024 * 1024;
    let mut data = Vec::new();
    response
        .into_reader()
        .take(MAX + 1)
        .read_to_end(&mut data)
        .map_err(|e| format!("Kroki — {e}"))?;
    if data.len() as u64 > MAX {
        return Err(tr(
            "Ответ Kroki превышает 8 МиБ",
            "The Kroki response exceeds 8 MiB",
        )
        .into());
    }
    if data.len() < 24 || !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return Err(tr(
            "Kroki не вернул изображение PNG",
            "Kroki did not return a PNG image",
        )
        .into());
    }
    let width = u32::from_be_bytes(data[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(data[20..24].try_into().unwrap());
    if width == 0 || height == 0 || width.saturating_mul(height) > 16_777_216 {
        return Err(tr(
            "Недопустимый размер изображения Kroki",
            "Invalid Kroki image dimensions",
        )
        .into());
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis,
        diagrams::{Mode, Session, Settings},
        resources::Images,
    };
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn only_plain_http_base_urls_are_allowed() {
        for input in [
            "file:///tmp",
            "ftp://server",
            "https://a:b@example.org",
            "https://example.org/#x",
            "https://example.org/?url=s",
            "",
        ] {
            assert!(endpoint(input).is_err());
        }
        assert_eq!(
            endpoint(" http://localhost:9000/kroki/ ").unwrap(),
            "http://localhost:9000/kroki"
        );
    }

    fn server(status: &'static str) -> (String, thread::JoinHandle<(String, String)>) {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/custom", socket.local_addr().unwrap());
        let worker = thread::spawn(move || {
            let (mut tcp, _) = socket.accept().unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut reader = BufReader::new(&tcp);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
            }
            let length = headers
                .to_ascii_lowercase()
                .lines()
                .find_map(|s| {
                    s.strip_prefix("content-length: ")
                        .map(|n| n.parse::<usize>().unwrap())
                })
                .unwrap();
            let mut data = vec![0; length];
            reader.read_exact(&mut data).unwrap();
            let mut png = Vec::new();
            png::Encoder::new(&mut png, 1, 1)
                .write_header()
                .unwrap()
                .write_image_data(&[0])
                .unwrap();
            write!(tcp,"HTTP/1.1 {status}\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",png.len()).unwrap();
            tcp.write_all(&png).unwrap();
            (headers, String::from_utf8(data).unwrap())
        });
        (base, worker)
    }

    #[test]
    fn online_sends_only_one_block_and_reuses_the_png() {
        let (address, worker) = server("200 OK");
        let session = Session::new(&Settings {
            mode: Mode::Online,
            address,
            consent: true,
        });
        let document = "= Private title\n:diagram-server-url: https://ignored.invalid\n\n[graphviz]\n----\ndigraph { A -> B }\n----";
        for _ in 0..2 {
            let mut images = Images::default();
            images.diagrams = Some(session.revision());
            let result = analysis::analyze_preview(document, None, Default::default(), images);
            assert!(
                result.body.contains("data:image/png;base64,iVBOR"),
                "{:?}",
                result.marks
            );
        }
        let (headers, body) = worker.join().unwrap();
        assert!(headers.starts_with("POST /custom/graphviz/png HTTP/1.1"));
        assert_eq!(body, "digraph { A -> B }");
    }

    #[test]
    fn auto_with_consent_uses_kroki_only_for_a_missing_tool() {
        let (address, worker) = server("200 OK");
        let session = Session::new(&Settings {
            mode: Mode::Auto,
            address,
            consent: true,
        });
        let revision = session.revision();
        assert_eq!(
            revision
                .dispatch("mermaid", "broken", |_, _| Err("syntax".into()))
                .unwrap_err(),
            "syntax"
        );
        let png = revision
            .dispatch("mermaid", "graph TD", |_, _| Ok(None))
            .unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let (headers, body) = worker.join().unwrap();
        assert!(headers.starts_with("POST /custom/mermaid/png "));
        assert_eq!(body, "graph TD");
    }

    #[test]
    fn redirects_cannot_forward_the_block() {
        let (address, worker) = server("307 Temporary Redirect\r\nLocation: /another");
        let error = render(&address, "mermaid", "graph TD").unwrap_err();
        worker.join().unwrap();
        assert!(error.contains("307"), "{error}");
    }
}
