//! Static Python/pytest discovery. tree-sitter parses dirty buffers without
//! importing user modules, evaluating decorators or collecting fixtures.

use serde_json::{json, Value};
use tree_sitter::{Node, Parser};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: &'static str,
    pub name: String,
    pub line: usize,
}

fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    node.utf8_text(source.as_bytes()).unwrap_or_default()
}

pub fn discover(path: &str, source: &str) -> Vec<Target> {
    if !path.ends_with(".py") && !path.ends_with(".pyw") {
        return vec![];
    }
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .expect("pinned Python grammar");
    let Some(tree) = parser.parse(source, None) else {
        return vec![];
    };
    if tree.root_node().has_error() {
        return vec![];
    }
    let filename = path.rsplit('/').next().unwrap_or(path);
    let tests = (filename.starts_with("test_") || filename.ends_with("_test.py"))
        && filename.ends_with(".py");
    let mut targets = Vec::new();
    if tests {
        targets.push(Target {
            kind: "all",
            name: path.to_owned(),
            line: 1,
        });
        visit(tree.root_node(), source, &mut Vec::new(), &mut targets);
    } else if !matches!(filename, "conftest.py" | "__main__.py" | "setup.py") {
        // A Python script does not need a main guard. Running it preserves
        // Python's __name__, sys.argv and sibling-import behavior.
        let mut cursor = tree.root_node().walk();
        let main = tree
            .root_node()
            .named_children(&mut cursor)
            .find_map(|node| {
                let node = if node.kind() == "decorated_definition" {
                    node.child_by_field_name("definition")?
                } else {
                    node
                };
                (node.kind() == "function_definition"
                    && node
                        .child_by_field_name("name")
                        .is_some_and(|n| text(n, source) == "main"))
                .then_some(node.start_position().row + 1)
            });
        targets.push(Target {
            kind: "script",
            name: path.to_owned(),
            line: main.unwrap_or(1),
        });
    }
    targets
}

fn visit(node: Node<'_>, source: &str, classes: &mut Vec<String>, targets: &mut Vec<Target>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        let declaration = if child.kind() == "decorated_definition" {
            child.child_by_field_name("definition").unwrap_or(child)
        } else {
            child
        };
        let name = declaration
            .child_by_field_name("name")
            .map(|n| text(n, source))
            .unwrap_or_default();
        if declaration.kind() == "class_definition" && name.starts_with("Test") {
            classes.push(name.to_owned());
            if let Some(body) = declaration.child_by_field_name("body") {
                visit(body, source, classes, targets);
            }
            classes.pop();
        } else if declaration.kind() == "function_definition" && name.starts_with("test_") {
            let mut chain = classes.clone();
            chain.push(name.to_owned());
            targets.push(Target {
                kind: "test",
                name: chain.join("::"),
                line: declaration.start_position().row + 1,
            });
        }
        // Never descend into arbitrary functions: nested helpers aren't
        // pytest items, even if their names begin with test_.
    }
}

pub fn arguments(path: &str, target: &Target) -> Value {
    let file = format!("./{path}");
    match target.kind {
        "script" => json!([file]),
        "all" => json!(["-m", "pytest", file]),
        _ => json!(["-m", "pytest", format!("{file}::{}", target.name)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_scripts_run_without_a_main_guard() {
        let targets = discover("hello world.py", "print('hello')\n");
        assert_eq!(
            arguments("hello world.py", &targets[0]),
            json!(["./hello world.py"])
        );
        assert!(discover("stub.pyi", "def main(): ...").is_empty());
        // Package main files use the existing module-aware toolbar provider.
        assert!(discover("pkg/__main__.py", "from . import helpers\n").is_empty());
    }

    #[test]
    fn pytest_items_have_exact_class_qualified_node_ids() {
        let source = "# def test_comment(): pass\ndef test_one(): pass\ndef test_other(): pass\nclass TestSuite:\n    @pytest.mark.parametrize('n', [1, 2])\n    def test_case(self, n): pass\ndef helper():\n    def test_nested(): pass\n";
        let targets = discover("tests/test_demo.py", source);
        assert_eq!(
            targets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            [
                "tests/test_demo.py",
                "test_one",
                "test_other",
                "TestSuite::test_case"
            ]
        );
        assert_eq!(
            arguments("tests/test_demo.py", &targets[3]),
            json!(["-m", "pytest", "./tests/test_demo.py::TestSuite::test_case"])
        );
    }
}
