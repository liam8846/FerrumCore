use proc_macro2::{TokenStream, TokenTree};
use std::collections::BTreeSet;

fn literals(tokens: TokenStream, bytes: &mut [u8]) {
    for token in tokens {
        match token {
            TokenTree::Group(group) => literals(group.stream(), bytes),
            TokenTree::Literal(lit) => {
                if let Some(span) = bytes.get_mut(lit.span().byte_range())
                    && !span.starts_with(b"/")
                {
                    for ch in span.iter_mut().filter(|ch| **ch != b'\n') {
                        *ch = b'x';
                    }
                }
            }
            _ => {}
        }
    }
}

pub(super) fn inspect(source: &str, tokens: TokenStream) -> (BTreeSet<usize>, Vec<usize>) {
    let mut bytes = source.as_bytes().to_vec();
    literals(tokens, &mut bytes);
    let mut code = BTreeSet::new();
    let mut comments = Vec::new();
    for (index, line) in bytes.split(|byte| *byte == b'\n').enumerate() {
        let line = line.trim_ascii();
        if line.is_empty()
            || line.starts_with(b"//!")
            || (line.starts_with(b"///") && !line.starts_with(b"////"))
        {
            continue;
        }
        code.insert(index + 1);
        if line.windows(2).any(|pair| pair == b"//" || pair == b"/*") {
            comments.push(index + 1);
        }
    }
    (code, comments)
}

#[test]
fn literals_and_line_docs_are_distinct_from_comments() {
    for sample in [
        r##"fn f(){let _=r#"/* no */ //"#;}"##,
        "/// 說明 https://example.invalid",
        "//! 模組",
    ] {
        assert!(
            inspect(sample, sample.parse().expect("合法來源"))
                .1
                .is_empty()
        );
    }
    for sample in [
        "//// 文字",
        "/*文字*/",
        "/** 文件 */",
        "/*! 文件 */",
        "fn f(){} // 文字",
    ] {
        assert_eq!(
            inspect(sample, sample.parse().expect("合法來源")).1,
            vec![1]
        );
    }
}
