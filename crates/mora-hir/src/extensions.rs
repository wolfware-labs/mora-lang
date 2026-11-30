//! Extension members (§6.9): where they are, found by name.
//!
//! An extension block declares no item. Its members are numbered as their
//! bodies are, `BodyOwner::Extension(block, member)`, and each namespace has
//! an index of them by name, which a member access whose receiver's type
//! does not declare the name looks in.

use mora_span::{Db, Project, SourceFile};
use rustc_hash::FxHashMap;

use crate::bodies::BodyOwner;
use crate::defs::{NamespaceId, def_map};
use crate::items::item_tree;

/// A method or a getter of an extension block: the body owner
/// `BodyOwner::Extension(block, member)` of `file`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExtensionMemberId {
    /// The project the file belongs to.
    pub project: Project,
    /// The file that declares the block.
    pub file: SourceFile,
    /// The block's position among the file's extension blocks.
    pub block: u32,
    /// The member's position in the block, counting from 1.
    pub member: u32,
}

impl ExtensionMemberId {
    /// The owner of the member's body.
    pub fn owner(self) -> BodyOwner {
        BodyOwner::Extension(self.block, self.member)
    }
}

/// The members of the extension blocks that the files of `namespace`
/// declare, by name, in the order of the files and then of the text. A
/// generic block waits for generics (§8.1), and a member without a name is
/// not found.
#[salsa::tracked(returns(ref))]
pub(crate) fn extension_members(
    db: &dyn Db,
    project: Project,
    namespace: NamespaceId,
) -> FxHashMap<String, Vec<ExtensionMemberId>> {
    let map = def_map(db, project);
    let mut index: FxHashMap<String, Vec<ExtensionMemberId>> = FxHashMap::default();
    for file in map.files() {
        if map.file_namespace(file) != Some(namespace) {
            continue;
        }
        for (block, decl) in (0u32..).zip(item_tree(db, file).extensions()) {
            if decl.is_generic {
                continue;
            }
            for (member, data) in (1u32..).zip(&decl.members) {
                if data.name.is_empty() {
                    continue;
                }
                index
                    .entry(data.name.clone())
                    .or_default()
                    .push(ExtensionMemberId {
                        project,
                        file,
                        block,
                        member,
                    });
            }
        }
    }
    index
}

#[cfg(test)]
mod tests {
    use mora_span::SourceFile;

    use super::*;
    use crate::test_db::{TestDb, app, file_named};

    #[test]
    fn the_index_of_a_namespace_lists_the_members_of_its_non_generic_blocks_by_name() {
        let db = TestDb::new();
        let a = "extension (s: string) {\n    public Length: int => 3;\n    \
                 Twice(): string => s;\n}\n\
                 extension<T> (t: T[]) {\n    Length: int => 0;\n}\n";
        let b = "extension (v: int) {\n    Twice(): int => v * 2;\n    \
                 Twice(n: int): int => v * n;\n}\n";
        let other = "extension (v: long) {\n    Twice(): long => v * 2;\n}\n";
        let project = app(
            &db,
            &[("src/A.mr", a), ("src/B.mr", b), ("src/Text/C.mr", other)],
        );
        let map = def_map(&db, project);
        let (a, b) = (
            file_named(&db, project, "src/A.mr"),
            file_named(&db, project, "src/B.mr"),
        );
        let index = extension_members(&db, project, map.root());
        let found = |name: &str| -> Vec<(SourceFile, u32, u32)> {
            index
                .get(name)
                .into_iter()
                .flatten()
                .map(|member| {
                    assert_eq!(member.project, project);
                    (member.file, member.block, member.member)
                })
                .collect()
        };
        assert_eq!(found("Length"), [(a, 0, 1)]);
        assert_eq!(found("Twice"), [(a, 0, 2), (b, 0, 1), (b, 0, 2)]);
        assert_eq!(index.len(), 2);
        let text = map.namespace(map.root()).children["Text"];
        assert_eq!(extension_members(&db, project, text)["Twice"].len(), 1);
    }
}
