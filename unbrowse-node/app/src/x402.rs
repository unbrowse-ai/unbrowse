//! x402 exact-EIP-3009 payments, shared by the node's captcha solver and `unb act`: a 402 requirement is signed
//! with the key the caller names and sent back as a `PAYMENT-SIGNATURE` header. No vendor is named here.

use alloy::primitives::{keccak256, Address, B256, U256};
use alloy::signers::local::PrivateKeySigner;
use alloy::signers::SignerSync;
use base64::Engine;
use serde_json::{json, Value};

/// Signs an exact EIP-3009 `TransferWithAuthorization` x402 payment header matching `unbrowse-rpc/src/x402.js`.
pub fn sign_x402_requirement(req: &Value, private_key_hex: &str, now_s: u64, nonce_bytes: [u8; 32]) -> Result<String, String> {
    let signer: PrivateKeySigner = private_key_hex
        .trim()
        .parse()
        .map_err(|_| "invalid UNBROWSE_X402_KEY (expected 32-byte hex private key)".to_string())?;
    let network = req.get("network").and_then(Value::as_str).ok_or("402 requirement missing network")?;
    let chain_id: u64 = network
        .strip_prefix("eip155:")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| format!("unsupported x402 network: {network}"))?;
    let asset_str = req.get("asset").and_then(Value::as_str).ok_or("402 requirement missing asset")?;
    let pay_to_str = req.get("payTo").and_then(Value::as_str).ok_or("402 requirement missing payTo")?;
    let amount_str = req
        .get("amount")
        .or_else(|| req.get("maxAmountRequired"))
        .and_then(Value::as_str)
        .ok_or("402 requirement missing amount")?;
    let asset: Address = asset_str.parse().map_err(|_| "invalid x402 asset address".to_string())?;
    let pay_to: Address = pay_to_str.parse().map_err(|_| "invalid x402 payTo address".to_string())?;
    let value: U256 = amount_str.parse().map_err(|_| "invalid x402 amount".to_string())?;
    let domain_name = req.pointer("/extra/name").and_then(Value::as_str).unwrap_or("USDC");
    let domain_version = req.pointer("/extra/version").and_then(Value::as_str).unwrap_or("2");
    let timeout = req.get("maxTimeoutSeconds").and_then(Value::as_u64).unwrap_or(300).clamp(30, 3600);
    let valid_after = now_s.saturating_sub(60);
    let valid_before = now_s + timeout;
    let nonce = B256::from(nonce_bytes);
    let from = signer.address();

    let domain_type = keccak256("EIP712Domain(string name,string version,uint256 chainId,address verifyingContract)");
    let mut domain_enc = Vec::with_capacity(5 * 32);
    domain_enc.extend_from_slice(domain_type.as_slice());
    domain_enc.extend_from_slice(keccak256(domain_name.as_bytes()).as_slice());
    domain_enc.extend_from_slice(keccak256(domain_version.as_bytes()).as_slice());
    domain_enc.extend_from_slice(&U256::from(chain_id).to_be_bytes::<32>());
    domain_enc.extend_from_slice(&pad_addr(asset));
    let domain_sep = keccak256(&domain_enc);

    let auth_type = keccak256("TransferWithAuthorization(address from,address to,uint256 value,uint256 validAfter,uint256 validBefore,bytes32 nonce)");
    let mut auth_enc = Vec::with_capacity(7 * 32);
    auth_enc.extend_from_slice(auth_type.as_slice());
    auth_enc.extend_from_slice(&pad_addr(from));
    auth_enc.extend_from_slice(&pad_addr(pay_to));
    auth_enc.extend_from_slice(&value.to_be_bytes::<32>());
    auth_enc.extend_from_slice(&U256::from(valid_after).to_be_bytes::<32>());
    auth_enc.extend_from_slice(&U256::from(valid_before).to_be_bytes::<32>());
    auth_enc.extend_from_slice(nonce.as_slice());
    let struct_hash = keccak256(&auth_enc);

    let mut digest_in = Vec::with_capacity(66);
    digest_in.extend_from_slice(&[0x19, 0x01]);
    digest_in.extend_from_slice(domain_sep.as_slice());
    digest_in.extend_from_slice(struct_hash.as_slice());
    let digest = keccak256(&digest_in);
    let sig = signer.sign_hash_sync(&digest).map_err(|e| format!("x402 sign failed: {e}"))?;
    let mut raw = sig.as_bytes();
    if raw[64] < 27 {
        raw[64] += 27;
    }

    let payload = json!({
        "x402Version": 2,
        "accepted": {
            "scheme": "exact",
            "network": network,
            "asset": asset_str,
            "amount": amount_str,
            "payTo": pay_to_str,
        },
        "payload": {
            "signature": format!("0x{}", hex::encode(raw)),
            "authorization": {
                "from": format!("{from:#x}"),
                "to": pay_to_str,
                "value": amount_str,
                "validAfter": valid_after.to_string(),
                "validBefore": valid_before.to_string(),
                "nonce": format!("0x{}", hex::encode(nonce_bytes)),
            }
        }
    });
    let bytes = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn pad_addr(a: Address) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[12..].copy_from_slice(a.as_slice());
    out
}

/// Picks the preferred network requirement from a 402 `accepts` array (preferring `preferred`, else first supported).
pub fn pick_requirement<'a>(challenge: &'a Value, preferred: &str) -> Option<&'a Value> {
    let accepts = challenge.get("accepts")?.as_array()?;
    accepts
        .iter()
        .find(|r| r.get("network").and_then(Value::as_str) == Some(preferred))
        .or_else(|| accepts.first())
}

