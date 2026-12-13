use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::Value;
use std::{fs::File, io::Read, path::Path};

// The unsigned protocol uses an 80-byte header and a u16 input length.
const MAX_TRANSACTION_BYTES: usize = 80 + u16::MAX as usize;
const MAX_TRANSACTION_BASE64: usize = MAX_TRANSACTION_BYTES.div_ceil(3) * 4;
// Encrypted imports above 16 MiB are refused, including unusually large legacy backups.
const MAX_WALLET_FILE_BYTES: usize = 16 * 1024 * 1024;
// Native freshness queries refuse JSON above 1 MiB rather than retaining an unlimited body.
const MAX_RPC_BYTES: usize = 1024 * 1024;

pub fn decode_transaction(encoded: &str) -> Result<Vec<u8>, String> {
    if encoded.len() > MAX_TRANSACTION_BASE64 {
        return Err("Transaction exceeds the protocol size limit".into());
    }
    let bytes = STANDARD
        .decode(encoded)
        .map_err(|_| "Invalid transaction encoding")?;
    if bytes.len() > MAX_TRANSACTION_BYTES {
        return Err("Transaction exceeds the protocol size limit".into());
    }
    Ok(bytes)
}

pub fn read_wallet_file(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|_| "Could not open wallet file")?;
    let mut bytes = Vec::new();
    file.take((MAX_WALLET_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read wallet file")?;
    if bytes.len() > MAX_WALLET_FILE_BYTES {
        return Err("Wallet file exceeds the 16 MiB import limit".into());
    }
    Ok(bytes)
}

pub async fn response_json(mut response: reqwest::Response) -> Result<Value, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "Could not read RPC response")?
    {
        if chunk.len() > MAX_RPC_BYTES - bytes.len() {
            return Err("RPC response exceeds the 1 MiB limit".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid RPC JSON response".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Write, net::TcpListener, time::Duration};

    #[test]
    fn transaction_bound_covers_protocol_maximum_and_base64_rounding() {
        let mut bytes = vec![0; MAX_TRANSACTION_BYTES];
        assert_eq!(decode_transaction(&STANDARD.encode(&bytes)).unwrap(), bytes);
        bytes.push(0);
        // One more decoded byte fits in the same Base64 length and still must fail.
        assert_eq!(STANDARD.encode(&bytes).len(), MAX_TRANSACTION_BASE64);
        assert!(decode_transaction(&STANDARD.encode(&bytes)).is_err());
        assert!(decode_transaction(&"A".repeat(MAX_TRANSACTION_BASE64 + 1)).is_err());
        assert!(decode_transaction("invalid!").is_err());
    }

    #[test]
    fn wallet_read_accepts_the_cap_and_refuses_one_more_byte() {
        let path = std::env::temp_dir().join(format!(
            "qubic-wallet-cap-{}",
            u64::from_ne_bytes(crate::keys::random_bytes().unwrap())
        ));
        let file = File::create(&path).unwrap();
        file.set_len(MAX_WALLET_FILE_BYTES as u64).unwrap();
        assert_eq!(
            read_wallet_file(&path).unwrap().len(),
            MAX_WALLET_FILE_BYTES
        );
        file.set_len((MAX_WALLET_FILE_BYTES + 1) as u64).unwrap();
        assert!(read_wallet_file(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }

    fn json_response(size: usize, chunked: bool) -> Result<Value, String> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0; 4096];
            stream.read(&mut request).unwrap();
            let body = format!("\"{}\"", "a".repeat(size - 2));
            if chunked {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                // No Content-Length: the reader must enforce the accumulated body limit.
                for chunk in body.as_bytes().chunks(8192) {
                    let _ = write!(stream, "{:x}\r\n", chunk.len());
                    if stream.write_all(chunk).is_err() || stream.write_all(b"\r\n").is_err() {
                        return;
                    }
                }
                let _ = stream.write_all(b"0\r\n\r\n");
            } else {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {size}\r\nConnection: close\r\n\r\n"
                )
                .unwrap();
                let _ = stream.write_all(body.as_bytes());
            }
        });
        let result = tauri::async_runtime::block_on(async {
            let response = reqwest::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap()
                .get(format!("http://{address}"))
                .send()
                .await
                .unwrap();
            response_json(response).await
        });
        server.join().unwrap();
        result
    }

    #[test]
    fn rpc_json_caps_the_body_with_or_without_content_length() {
        assert_eq!(
            json_response(MAX_RPC_BYTES, false)
                .unwrap()
                .as_str()
                .unwrap()
                .len(),
            MAX_RPC_BYTES - 2
        );
        assert_eq!(
            json_response(MAX_RPC_BYTES, true)
                .unwrap()
                .as_str()
                .unwrap()
                .len(),
            MAX_RPC_BYTES - 2
        );
        assert_eq!(
            json_response(MAX_RPC_BYTES + 1, true).unwrap_err(),
            "RPC response exceeds the 1 MiB limit"
        );
    }
}
