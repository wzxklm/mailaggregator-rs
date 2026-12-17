use crate::{Endpoint, Security};

/// 公共数据库缺少、但常用的服务商。地址均已实际连接并核对证书。
struct Preset {
    domains: &'static [&'static str],
    /// 企业邮箱使用客户自己的域名，只能通过 MX 主机识别。
    mx_prefixes: &'static [&'static str],
    mx_suffixes: &'static [&'static str],
    imap: (&'static str, u16),
    smtp: (&'static str, u16),
}

const PRESETS: &[Preset] = &[
    Preset {
        domains: &["fastmail.com", "fastmail.fm"],
        mx_prefixes: &[],
        mx_suffixes: &[".messagingengine.com"],
        imap: ("imap.fastmail.com", 993),
        smtp: ("smtp.fastmail.com", 465),
    },
    Preset {
        domains: &["sina.com"],
        mx_prefixes: &[],
        mx_suffixes: &[],
        imap: ("imap.sina.com", 993),
        smtp: ("smtp.sina.com", 465),
    },
    Preset {
        domains: &["aliyun.com"],
        mx_prefixes: &[],
        mx_suffixes: &[],
        imap: ("imap.aliyun.com", 993),
        smtp: ("smtp.aliyun.com", 465),
    },
    Preset {
        domains: &["139.com"],
        mx_prefixes: &[],
        mx_suffixes: &[],
        imap: ("imap.139.com", 993),
        smtp: ("smtp.139.com", 465),
    },
    // 腾讯企业邮箱与 QQ 邮箱的 MX 同属 qq.com，必须靠主机名前缀区分。
    Preset {
        domains: &[],
        mx_prefixes: &["mxbiz"],
        mx_suffixes: &[".qq.com"],
        imap: ("imap.exmail.qq.com", 993),
        smtp: ("smtp.exmail.qq.com", 465),
    },
    Preset {
        domains: &[],
        mx_prefixes: &[],
        mx_suffixes: &[".mxhichina.com"],
        imap: ("imap.qiye.aliyun.com", 993),
        smtp: ("smtp.qiye.aliyun.com", 465),
    },
    Preset {
        domains: &[],
        mx_prefixes: &["qiye163"],
        mx_suffixes: &[".mxmail.netease.com"],
        imap: ("imap.qiye.163.com", 993),
        smtp: ("smtp.qiye.163.com", 465),
    },
];

impl Preset {
    fn endpoints(&self) -> (Endpoint, Endpoint) {
        let endpoint = |(host, port): (&str, u16)| Endpoint {
            host: host.to_owned(),
            port,
            security: Security::Tls,
        };
        (endpoint(self.imap), endpoint(self.smtp))
    }
}

pub(super) fn by_domain(domain: &str) -> Option<(Endpoint, Endpoint)> {
    PRESETS
        .iter()
        .find(|p| p.domains.contains(&domain))
        .map(Preset::endpoints)
}

pub(super) fn by_mx(host: &str) -> Option<(Endpoint, Endpoint)> {
    PRESETS
        .iter()
        .find(|p| {
            p.mx_suffixes.iter().any(|s| host.ends_with(s))
                && (p.mx_prefixes.is_empty() || p.mx_prefixes.iter().any(|s| host.starts_with(s)))
        })
        .map(Preset::endpoints)
}
