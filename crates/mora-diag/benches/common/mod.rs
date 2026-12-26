use std::fmt::Write;

/// About 1,000 lines of declarations, ending with the method the
/// diagnostic points into.
pub fn text() -> String {
    let mut text = String::new();
    for n in 0..100 {
        writeln!(
            text,
            "/// Café n° {n}.\n\
             public class Store{n} {{\n\
             \x20   private _count: int;\n\
             \n\
             \x20   public Add(x: int): int {{\n\
             \x20       _count = _count + x;\n\
             \x20       return _count;\n\
             \x20   }}\n\
             }}"
        )
        .unwrap();
    }
    text.push_str(
        "public class Pool {\n    public Return(conn: Connection) {\n        _idle.Add(conn);\n    }\n}\n",
    );
    text
}
