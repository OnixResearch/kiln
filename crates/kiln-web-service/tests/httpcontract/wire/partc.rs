use std::io::Read;
use std::io::Write;

const DRIP_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(5);
const MAX_ACCEPT_POLLS: usize = 400;
const RETRY_OBSERVATION_POLLS: usize = 16;
const MAX_HEADER_READS: usize = 32;

pub enum Fault {
    Missing,
    WrongType,
    Extra,
    InvalidJson,
    LongLength,
    ShortLength,
    Oversized,
    Drip,
    Stall,
    ErrorOversized,
}

fn build_server_config() -> Result<std::sync::Arc<rustls::ServerConfig>, String> {
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        // Already installed in this test process.
    }
    let certs = rustls_pemfile::certs(&mut std::io::Cursor::new(super::parta::CERT))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("cert parse: {error}"))?;
    let key = rustls_pemfile::private_key(&mut std::io::Cursor::new(super::parta::KEY))
        .map_err(|error| format!("key parse: {error}"))?
        .ok_or_else(|| "private key absent".to_owned())?;
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|error| format!("server tls config: {error}"))?;
    Ok(std::sync::Arc::new(config))
}

fn read_request_headers(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
) {
    let mut bytes = Vec::with_capacity(super::parta::READ_CHUNK);
    let mut block = [0_u8; super::parta::READ_CHUNK];
    for _ in 0..MAX_HEADER_READS {
        if bytes.windows(4).any(|part| part == b"\r\n\r\n") {
            break;
        }
        let Ok(n) = stream.read(&mut block) else {
            break;
        };
        if n == 0 || bytes.len().saturating_add(n) > super::parta::HEADER_LIMIT {
            break;
        }
        if let Some(slice) = block.get(..n) {
            bytes.extend_from_slice(slice);
        }
    }
}

fn apply_fault_body(fault: &Fault, real: &[u8]) -> Result<Vec<u8>, String> {
    match fault {
        Fault::Missing | Fault::WrongType | Fault::Extra => {
            let mut value: serde_json::Value =
                serde_json::from_slice(real).map_err(|error| format!("fault json: {error}"))?;
            let object = value
                .as_object_mut()
                .ok_or_else(|| "fault body must be object".to_owned())?;
            match fault {
                Fault::Missing => {
                    let _removed = object.remove("enrolled");
                }
                Fault::WrongType => {
                    let _prev = object.insert("available".into(), serde_json::json!("wrong type"));
                }
                Fault::Extra => {
                    let _prev = object.insert("unexpected".into(), serde_json::json!(true));
                }
                Fault::InvalidJson
                | Fault::LongLength
                | Fault::ShortLength
                | Fault::Oversized
                | Fault::Drip
                | Fault::Stall
                | Fault::ErrorOversized => {}
            }
            serde_json::to_vec(&value).map_err(|error| format!("fault serialize: {error}"))
        }
        Fault::InvalidJson => {
            let mut truncated = real.to_vec();
            let _last = truncated.pop();
            Ok(truncated)
        }
        Fault::Oversized | Fault::ErrorOversized => Ok(vec![
            b' ';
            crate::harness::CLIENT_BODY_LIMIT
                .saturating_add(1)
        ]),
        Fault::LongLength | Fault::ShortLength | Fault::Drip | Fault::Stall => Ok(real.to_vec()),
    }
}

fn write_dripped_body(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    body: &[u8],
) {
    for byte in body {
        std::thread::sleep(DRIP_INTERVAL);
        if stream.write_all(&[*byte]).is_err() {
            break;
        }
    }
}

fn write_stub_response(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    fault: &Fault,
    body: &[u8],
) {
    let status = if matches!(fault, Fault::ErrorOversized) {
        "401 Unauthorized"
    } else {
        "200 OK"
    };
    if matches!(fault, Fault::Oversized | Fault::ErrorOversized) {
        let head = format!(
            "HTTP/1.1 {status}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
            body.len()
        );
        if stream.write_all(head.as_bytes()).is_err()
            || stream.write_all(body).is_err()
            || stream.write_all(b"\r\n0\r\n\r\n").is_err()
        {
            return;
        }
        if let Ok(()) = stream.flush() {}
        return;
    }
    let length = match fault {
        Fault::LongLength => body.len().saturating_add(1),
        Fault::ShortLength => body.len().saturating_sub(1),
        Fault::Missing
        | Fault::WrongType
        | Fault::Extra
        | Fault::InvalidJson
        | Fault::Oversized
        | Fault::Drip
        | Fault::Stall
        | Fault::ErrorOversized => body.len(),
    };
    let head =
        format!("HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    match fault {
        Fault::Drip => write_dripped_body(stream, body),
        Fault::Stall => std::thread::sleep(super::parta::STUB_DEADLINES.total),
        Fault::Missing
        | Fault::WrongType
        | Fault::Extra
        | Fault::InvalidJson
        | Fault::LongLength
        | Fault::ShortLength
        | Fault::Oversized
        | Fault::ErrorOversized => if let Ok(()) = stream.write_all(body) {},
    }
    if let Ok(()) = stream.flush() {}
}

fn observe_extra_connections(listener: &std::net::TcpListener) -> usize {
    let mut extra: usize = 0;
    for _ in 0..RETRY_OBSERVATION_POLLS {
        if listener.accept().is_ok() {
            extra = extra.saturating_add(1);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    extra
}

fn serve_one_connection(
    socket: std::net::TcpStream,
    config: std::sync::Arc<rustls::ServerConfig>,
    fault: &Fault,
    real: &[u8],
) -> Result<(), String> {
    socket
        .set_read_timeout(Some(super::parta::STUB_DEADLINES.body_idle))
        .map_err(|error| format!("stub timeout: {error}"))?;
    let conn = rustls::ServerConnection::new(config)
        .map_err(|error| format!("stub server connection: {error}"))?;
    let mut stream = rustls::StreamOwned::new(conn, socket);
    read_request_headers(&mut stream);
    let body = apply_fault_body(fault, real)?;
    write_stub_response(&mut stream, fault, &body);
    Ok(())
}

pub(super) fn stub(
    fault: Fault,
    real: &[u8],
) -> crate::harness::TestResult<(
    std::net::SocketAddr,
    std::thread::JoinHandle<Result<usize, String>>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let real = real.to_vec();
    let thread = std::thread::spawn(move || -> Result<usize, String> {
        let config = build_server_config()?;
        for _ in 0..MAX_ACCEPT_POLLS {
            match listener.accept() {
                Ok((socket, _)) => {
                    serve_one_connection(socket, config, &fault, &real)?;
                    return Ok(1_usize.saturating_add(observe_extra_connections(&listener)));
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(error) => return Err(format!("stub accept: {error}")),
            }
        }
        Ok(0)
    });
    Ok((addr, thread))
}
