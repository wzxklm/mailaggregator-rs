//! 各服务商与标准行为不同的地方。

/// 服务商是否在发信后自动把邮件存入“已发送”。此时客户端再存一次会重复。
pub fn saves_sent_mail(smtp_host: &str) -> bool {
    matches_domain(
        smtp_host,
        &[
            "gmail.com",
            "googlemail.com",
            "office365.com",
            "outlook.com",
        ],
    )
}

/// 网易系邮箱要求客户端用 ID 命令表明身份，否则打开邮箱时报 "Unsafe Login"。
pub fn requires_client_id(imap_host: &str) -> bool {
    matches_domain(imap_host, &["163.com", "126.com", "yeah.net", "188.com"])
}

fn matches_domain(host: &str, domains: &[&str]) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    domains.iter().any(|domain| {
        host.strip_suffix(domain)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_match_whole_labels() {
        assert!(saves_sent_mail("smtp.gmail.com"));
        assert!(saves_sent_mail("SMTP-MAIL.outlook.com"));
        assert!(!saves_sent_mail("smtp.notgmail.com"));
        assert!(!saves_sent_mail("smtp.163.com"));
        assert!(requires_client_id("imap.163.com"));
        assert!(!requires_client_id("imap.x163.com"));
    }
}
