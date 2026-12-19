use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use anyhow::{anyhow, Result};
use reqwest::Client;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, RwLock};

pub const DNS_PORT: u16 = 15353;

#[derive(Debug, Clone, Default)]
pub struct DnsConfig {
    pub local_domains: Vec<String>,
    pub local_ip: Option<Ipv4Addr>,
}

#[derive(Clone)]
pub struct DnsServer {
    client: Client,
    config: Arc<RwLock<DnsConfig>>,
    visits: Option<mpsc::UnboundedSender<String>>,
}

impl DnsServer {
    pub fn new(config: Arc<RwLock<DnsConfig>>) -> Result<Self> {
        let client = Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .user_agent(format!("wireproxy-router/{}", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            client,
            config,
            visits: None,
        })
    }

    /// Подключает поток посещённых доменов из DNS-запросов LAN.
    pub fn with_visits(mut self, visits: mpsc::UnboundedSender<String>) -> Self {
        self.visits = Some(visits);
        self
    }

    pub fn spawn(self, bind: &str) -> Result<()> {
        let addr: SocketAddr = format!("{bind}:{DNS_PORT}")
            .parse()
            .map_err(|e| anyhow!("DNS bind: {e}"))?;
        let std_sock = std::net::UdpSocket::bind(addr)?;
        std_sock.set_nonblocking(true)?;
        let udp = Arc::new(UdpSocket::from_std(std_sock)?);
        let server_udp = self.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            loop {
                match udp.recv_from(&mut buf).await {
                    Ok((len, peer)) => {
                        let query = buf[..len].to_vec();
                        let server = server_udp.clone();
                        let socket = udp.clone();
                        tokio::spawn(async move {
                            if let Ok(response) = server.handle_query(&query).await {
                                let _ = socket.send_to(&response, peer).await;
                            }
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                }
            }
        });
        let server_tcp = self;
        tokio::spawn(async move {
            let listener = match TcpListener::bind(addr).await {
                Ok(listener) => listener,
                Err(error) => {
                    crate::logging::log(format!("DNS TCP bind {addr}: {error}"));
                    return;
                }
            };
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        let server = server_tcp.clone();
                        tokio::spawn(async move {
                            let _ = handle_tcp(stream, server).await;
                        });
                    }
                    Err(_) => {
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                    }
                }
            }
        });
        Ok(())
    }

    async fn handle_query(&self, query: &[u8]) -> Result<Vec<u8>> {
        if query.len() < 12 {
            return Err(anyhow!("слишком короткий DNS-запрос"));
        }
        if let Some((name, qtype, question_end)) = parse_question(query) {
            let cfg = self.config.read().await.clone();
            if let Some(local_ip) = cfg.local_ip {
                if cfg
                    .local_domains
                    .iter()
                    .any(|domain| !domain.is_empty() && name.eq_ignore_ascii_case(domain))
                {
                    return Ok(local_response(query, qtype, question_end, local_ip));
                }
            }
            // A/AAAA/HTTPS-запросы обычных сайтов — это и есть посещённые
            // домены LAN. Локальные имена отсекаются в потребителе канала.
            if matches!(qtype, 1 | 28 | 65) {
                if let Some(tx) = self.visits.as_ref() {
                    let _ = tx.send(name);
                }
            }
        }
        match self.resolve_doh(query).await {
            Ok(response) => Ok(response),
            Err(error) => {
                crate::logging::log(format!("DNS DoH failed: {error:#}"));
                Ok(servfail(query))
            }
        }
    }

    async fn resolve_doh(&self, query: &[u8]) -> Result<Vec<u8>> {
        let mut last_error = None;
        for url in ["https://1.1.1.1/dns-query", "https://8.8.8.8/dns-query"] {
            match self
                .client
                .post(url)
                .header("Content-Type", "application/dns-message")
                .header("Accept", "application/dns-message")
                .body(query.to_vec())
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => {
                    let bytes = response.bytes().await?;
                    if bytes.len() >= 12 {
                        return Ok(bytes.to_vec());
                    }
                    last_error = Some(anyhow!("DoH ответ слишком короткий"));
                }
                Ok(response) => {
                    last_error = Some(anyhow!("DoH HTTP {}", response.status()));
                }
                Err(error) => {
                    last_error = Some(anyhow!(error));
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow!("DoH недоступен")))
    }
}

async fn handle_tcp(mut stream: TcpStream, server: DnsServer) -> Result<()> {
    loop {
        let mut len_buf = [0u8; 2];
        if stream.read_exact(&mut len_buf).await.is_err() {
            return Ok(());
        }
        let len = u16::from_be_bytes(len_buf) as usize;
        if len == 0 || len > 65535 {
            return Ok(());
        }
        let mut query = vec![0u8; len];
        stream.read_exact(&mut query).await?;
        let response = server.handle_query(&query).await?;
        let out_len = response.len().min(u16::MAX as usize) as u16;
        stream.write_all(&out_len.to_be_bytes()).await?;
        stream.write_all(&response[..out_len as usize]).await?;
        stream.flush().await?;
    }
}

fn parse_question(packet: &[u8]) -> Option<(String, u16, usize)> {
    if packet.len() < 12 {
        return None;
    }
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    if qdcount == 0 {
        return None;
    }
    let mut pos = 12usize;
    let mut labels = Vec::new();
    loop {
        if pos >= packet.len() {
            return None;
        }
        let len = packet[pos] as usize;
        pos += 1;
        if len == 0 {
            break;
        }
        if len & 0xC0 != 0 || pos + len > packet.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&packet[pos..pos + len]).to_string());
        pos += len;
    }
    if pos + 4 > packet.len() {
        return None;
    }
    let qtype = u16::from_be_bytes([packet[pos], packet[pos + 1]]);
    let end = pos + 4;
    Some((labels.join("."), qtype, end))
}

fn local_response(query: &[u8], qtype: u16, question_end: usize, ip: Ipv4Addr) -> Vec<u8> {
    let mut response = Vec::with_capacity(question_end + 16);
    response.extend_from_slice(&query[..2]);
    // QR=1, AA=1, RD copied, RA=1, NOERROR
    let rd = query.get(2).copied().unwrap_or(0) & 0x01;
    let flags: u16 = 0x8400 | ((rd as u16) << 8) | 0x0080;
    response.extend_from_slice(&flags.to_be_bytes());
    response.extend_from_slice(&1u16.to_be_bytes());
    let answer_count: u16 = if qtype == 1 { 1 } else { 0 };
    response.extend_from_slice(&answer_count.to_be_bytes());
    response.extend_from_slice(&0u16.to_be_bytes());
    response.extend_from_slice(&0u16.to_be_bytes());
    response.extend_from_slice(&query[12..question_end]);
    if qtype == 1 {
        // pointer to the question name
        response.extend_from_slice(&[0xC0, 0x0C]);
        response.extend_from_slice(&1u16.to_be_bytes()); // A
        response.extend_from_slice(&1u16.to_be_bytes()); // IN
        response.extend_from_slice(&60u32.to_be_bytes());
        response.extend_from_slice(&4u16.to_be_bytes());
        response.extend_from_slice(&ip.octets());
    }
    response
}

fn servfail(query: &[u8]) -> Vec<u8> {
    if query.len() < 12 {
        return Vec::new();
    }
    let mut response = query[..12].to_vec();
    response[2] = 0x81;
    response[3] = 0x82;
    response[6] = 0;
    response[7] = 0;
    response[8] = 0;
    response[9] = 0;
    response[10] = 0;
    response[11] = 0;
    response
}
