//! Just enough HTTP to serve pages and simple requests to a browser on this computer.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

/// How long a browser can take to send its request or to accept data.
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_REQUEST: u64 = 16 * 1024;

/// Starts listening and returns the port, which `0` leaves to the OS. Only this computer can
/// connect. `accept` never waits, so it can be called on a timer.
pub fn listen(port: u16) -> io::Result<(TcpListener, u16)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    Ok((listener, port))
}

#[derive(Default)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub body: String,
    host: String,
    origin: String,
}

impl Request {
    pub fn read(stream: &TcpStream) -> io::Result<Self> {
        // On macOS, an accepted connection starts out not waiting, like its listener.
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let mut reader = BufReader::new(stream.take(MAX_REQUEST));

        let mut first = String::new();
        reader.read_line(&mut first)?;
        let mut words = first.split_whitespace().map(str::to_string);
        let method = words.next().unwrap_or_default();
        let mut path = words.next().unwrap_or_default();
        path.truncate(path.find('?').unwrap_or(path.len()));
        let mut request = Self { method, path, ..Self::default() };

        let mut length = 0;
        for line in reader.by_ref().lines() {
            let line = line?;
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').unwrap_or_default();
            let value = value.trim();
            match name.to_ascii_lowercase().as_str() {
                "host" => request.host = value.to_ascii_lowercase(),
                "origin" => request.origin = value.to_ascii_lowercase(),
                "content-length" => length = value.parse().map_err(io::Error::other)?,
                _ => {}
            }
        }
        reader.take(length).read_to_string(&mut request.body)?;
        if request.body.len() as u64 != length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(request)
    }

    /// Whether to trust it, for a server on `port`. Any website can make the user's browser
    /// send requests to this computer. The browser says who's asking, so this refuses:
    ///
    /// - sites that point their own name at this computer, to read from it
    /// - requests to change something (all but `GET`) that aren't from our own page
    pub fn is_trusted(&self, port: u16) -> bool {
        let hosts = [format!("127.0.0.1:{port}"), format!("localhost:{port}")];
        let own_page = self.origin == format!("http://{}", self.host);
        hosts.contains(&self.host) && (self.method == "GET" || own_page)
    }
}

/// Sends a whole response. `status` is such as `200 OK`, and `kind` the content type.
pub fn respond(mut stream: &TcpStream, status: &str, kind: &str, body: &str) -> io::Result<()> {
    let length = body.len();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {kind}; charset=utf-8\r\n\
         Content-Length: {length}\r\nCache-Control: no-store\r\n\
         X-Frame-Options: DENY\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(body.as_bytes())
}

/// Sends each update to the browser's `EventSource`, until it goes away or `updates` ends.
pub fn stream_events(
    mut stream: &TcpStream,
    updates: impl IntoIterator<Item = String>,
) -> io::Result<()> {
    stream.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
          Cache-Control: no-store\r\nConnection: close\r\n\r\n",
    )?;
    for update in updates {
        stream.write_all(format!("data: {update}\n\n").as_bytes())?;
    }
    Ok(())
}

/// By the path's ending; HTML if it has none.
pub fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.') {
        Some((_, "css")) => "text/css",
        Some((_, "js")) => "text/javascript",
        Some((_, "svg")) => "image/svg+xml",
        _ => "text/html",
    }
}
