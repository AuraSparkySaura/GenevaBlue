use super::verbatim;

#[test]
fn synthetic_long_paths() {
    let wide = |s: &str| s.encode_utf16().collect::<Vec<_>>();
    for (root, prefix) in [
        (r"C:\root\", r"\\?\C:\root"),
        (r"\\share\folder", r"\\?\UNC\share\folder"),
        (r"\\?\D:\space here", r"\\?\D:\space here"),
    ] {
        for (tail, clean) in [
            ("", ""),
            ("/./", ""),
            ("a/../b", r"\b"),
            ("../../a//b/./c", r"\a\b\c"),
            ("a/../..", ""),
            ("file.ext", r"\file.ext"),
            ("a b\\..\\c", r"\c"),
            ("one/two/../../../three", r"\three"),
            ("a/.../b", r"\a\...\b"),
        ] {
            assert_eq!(
                verbatim(&wide(root), &wide(tail)),
                wide(&format!("{prefix}{clean}"))
            );
        }
        let mut tail = vec![65u16; 4096];
        tail.extend([0xd83d, 0xde80]);
        let mut expected = wide(prefix);
        expected.push(92);
        expected.extend(&tail);
        assert_eq!(verbatim(&wide(root), &tail), expected);
    }
}
