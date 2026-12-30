use std::net::{IpAddr, Ipv6Addr};

#[cfg(test)]
mod tests;

/// 匿名來源配額的正規身分。IPv4 保留完整位址，原生 IPv6 固定聚合至 `/64`。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SourceIdentity(IpAddr);

impl SourceIdentity {
    /// 從可信代理解析後的來源位址建立身分。IPv4 映射位址先正規化為 IPv4。
    ///
    /// ```
    /// use ferrum_kernel::SourceIdentity;
    /// use std::net::{IpAddr, Ipv6Addr};
    ///
    /// let left: IpAddr = "2001:db8:1:2::1".parse()?;
    /// let right: IpAddr = "2001:db8:1:2::ffff".parse()?;
    /// assert_eq!(SourceIdentity::new(left), SourceIdentity::new(right));
    /// assert_eq!(
    ///     SourceIdentity::new(IpAddr::V6(Ipv6Addr::from(0xffff_7f00_0001u128))),
    ///     SourceIdentity::new(IpAddr::from([127, 0, 0, 1])),
    /// );
    /// # Ok::<(), std::net::AddrParseError>(())
    /// ```
    pub fn new(address: IpAddr) -> Self {
        let address = match address.to_canonical() {
            IpAddr::V4(ip) => IpAddr::V4(ip),
            IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64))),
        };
        Self(address)
    }

    /// 取得可供雜湊或本機索引使用的正規位址。
    pub const fn address(self) -> IpAddr {
        self.0
    }
}

impl From<IpAddr> for SourceIdentity {
    fn from(value: IpAddr) -> Self {
        Self::new(value)
    }
}
