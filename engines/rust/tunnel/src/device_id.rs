use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRegisterRequest {
    pub device_id: String,
    pub host_id: String,
    pub addresses: Vec<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host_key: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fixed_verifier: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub temp_verifier: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRegisterResponse {
    pub device_id: String,
    pub room: String,
    #[serde(default)]
    pub relay_addr: String,
    #[serde(default)]
    pub relay_enabled: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceResolveRequest {
    device_id: String,
    fixed_verifier: String,
    temp_verifier: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceResolveResponse {
    pub device_id: String,
    pub room: String,
    pub host_id: String,
    pub addresses: Vec<String>,
    #[serde(default)]
    pub host_key: String,
    pub auth_mode: String,
    pub access_grant: String,
    #[serde(default)]
    pub relay_addr: String,
    #[serde(default)]
    pub relay_enabled: bool,
}

/// 清理用户输入中的空格和短横线并校验 9 位设备 ID 格式（首位非 0）
/// 参数：raw - 原始输入字符串（如 "384 912 605" 或 "384-912-605"）
/// 返回：9 位纯数字设备 ID 或格式错误说明
pub fn normalize_device_id(raw: &str) -> Result<String, String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-'))
        .collect();
    let bytes = cleaned.as_bytes();
    if bytes.len() != 9 || bytes[0] == b'0' || !bytes.iter().all(|b| b.is_ascii_digit()) {
        return Err("请输入 9 位数字设备 ID".into());
    }
    Ok(cleaned)
}

/// 将 9 位设备 ID 格式化为 3-3-3 分组展示（如 "384 912 605"）
/// 参数：device_id - 9 位纯数字设备 ID
/// 返回：带空格分组的展示文本
pub fn format_device_id(device_id: &str) -> String {
    if let Ok(clean) = normalize_device_id(device_id) {
        format!("{} {} {}", &clean[0..3], &clean[3..6], &clean[6..9])
    } else {
        device_id.to_owned()
    }
}

/// 基于 Host 持有者凭据与 host_id 确定性派生 9 位设备 ID（与服务端算法一致）
/// 参数：owner - 64 位十六进制持有者凭据；host_id - Host UUID
/// 返回：9 位纯数字设备 ID
pub fn derive_device_id(owner: &str, host_id: &str) -> String {
    // 1. 计算 SHA-256 摘要
    let input = format!("piulink-device-id-v1\n{owner}\n{host_id}");
    let digest = Sha256::digest(input.as_bytes());
    // 2. 取前 8 字节大端整数映射到 [100000000, 999999999]
    let mut num = 0u64;
    for &b in &digest[0..8] {
        num = (num << 8) | u64::from(b);
    }
    let id = 100_000_000 + (num % 900_000_000);
    format!("{id:09}")
}

/// 计算指定设备 ID 与密码模式（fixed / temp）的 SHA-256 摘要，避免明文密码上云
/// 参数：device_id - 9 位设备 ID；mode - "fixed" 或 "temp"；password - 明文密码
/// 返回：64 位小写十六进制 SHA-256 摘要
pub fn compute_password_verifier(device_id: &str, mode: &str, password: &str) -> String {
    let input = format!("piulink-pwd-v1\n{device_id}\n{mode}\n{password}");
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Host 向自建信令服务注册或续期 9 位设备 ID 及双模式密码摘要
/// 参数：service_base - 信令服务基础 URL；owner - Host 持有者凭据；req - 注册请求体
/// 返回：服务端确认的设备 ID、房间号与中继状态
pub fn register_device(
    service_base: &str,
    owner: &str,
    req: &DeviceRegisterRequest,
) -> Result<DeviceRegisterResponse, String> {
    let url = format!("{service_base}v1/device/register");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut resp = agent
        .post(&url)
        .header("Authorization", &format!("Bearer {owner}"))
        .send_json(req)
        .map_err(|e| format!("register device failed: {e}"))?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(format!("register device rejected with HTTP {status}"));
    }
    resp.body_mut()
        .read_json::<DeviceRegisterResponse>()
        .map_err(|e| format!("decode register device response: {e}"))
}

/// 客户端使用 9 位设备 ID 与密码向自建信令服务解析目标 Host 连接信息
/// 参数：service_base - 信令服务基础 URL；raw_device_id - 用户输入的 9 位 ID；password - 用户输入的固定或临时密码
/// 返回：解析后的房间号、Host UUID、候选地址、鉴权模式及免弹窗票据
pub fn resolve_device(
    service_base: &str,
    raw_device_id: &str,
    password: &str,
) -> Result<DeviceResolveResponse, String> {
    // 1. 规范化 9 位设备 ID 并校验密码非空
    let device_id = normalize_device_id(raw_device_id)?;
    let trimmed_pwd = password.trim();
    if trimmed_pwd.is_empty() {
        return Err("请输入连接密码".into());
    }

    // 2. 同时计算固定密码与临时密码摘要，不向服务端发送明文密码
    let body = DeviceResolveRequest {
        fixed_verifier: compute_password_verifier(&device_id, "fixed", trimmed_pwd),
        temp_verifier: compute_password_verifier(&device_id, "temp", trimmed_pwd),
        device_id,
    };
    let url = format!("{service_base}v1/device/resolve");
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(8)))
        .http_status_as_error(false)
        .build()
        .new_agent();

    // 3. 发起解析请求并按状态码映射友好提示
    let mut resp = agent
        .post(&url)
        .send_json(&body)
        .map_err(|e| format!("连接服务器失败: {e}"))?;
    match resp.status().as_u16() {
        200 => resp
            .body_mut()
            .read_json::<DeviceResolveResponse>()
            .map_err(|e| format!("解析服务器响应失败: {e}")),
        401 => Err("连接密码错误".into()),
        404 => Err("目标设备未在线或设备 ID 不存在".into()),
        429 => Err("密码错误次数过多，请稍后再试".into()),
        code => Err(format!("设备解析失败 (HTTP {code})")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_normalize_and_format() {
        assert_eq!(normalize_device_id("384 912 605").unwrap(), "384912605");
        assert_eq!(normalize_device_id("384-912-605").unwrap(), "384912605");
        assert_eq!(format_device_id("384912605"), "384 912 605");
        assert!(normalize_device_id("012345678").is_err());
        assert!(normalize_device_id("12345").is_err());
    }

    #[test]
    fn device_id_derivation_is_stable() {
        let owner = "a".repeat(64);
        let host_id = "12345678-1234-4234-8234-123456789abc";
        let derived = derive_device_id(&owner, host_id);
        assert_eq!(derived.len(), 9);
        assert_ne!(derived.as_bytes()[0], b'0');
        assert_eq!(derived, derive_device_id(&owner, host_id));
    }
}
