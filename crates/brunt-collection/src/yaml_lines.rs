use std::collections::HashMap;

use saphyr_parser::{Event, Parser};

/// Maps dotted YAML paths (such as `http.unknownKey` or `runtime.scripts[0]`)
/// to their 1-based starting line number in the source document.
#[derive(Debug, Default)]
pub(crate) struct YamlLineIndex {
    lines: HashMap<String, usize>,
}

enum Container {
    Mapping {
        expect_key: bool,
        current_key: Option<String>,
    },
    Sequence {
        index: usize,
    },
}

impl YamlLineIndex {
    pub(crate) fn build(input: &str) -> Self {
        let mut lines = HashMap::new();
        let mut stack: Vec<(String, Container)> = Vec::new();
        let parser = Parser::new_from_str(input);

        for item in parser {
            let Ok((event, span)) = item else {
                break;
            };
            let line = span.start.line();

            match event {
                Event::StreamStart
                | Event::StreamEnd
                | Event::DocumentStart(_)
                | Event::DocumentEnd
                | Event::Nothing => {}

                Event::MappingStart(_, _) => {
                    let path = next_value_path(&mut stack, line, &mut lines);
                    stack.push((
                        path,
                        Container::Mapping {
                            expect_key: true,
                            current_key: None,
                        },
                    ));
                }

                Event::MappingEnd => {
                    stack.pop();
                }

                Event::SequenceStart(_, _) => {
                    let path = next_value_path(&mut stack, line, &mut lines);
                    stack.push((path, Container::Sequence { index: 0 }));
                }

                Event::SequenceEnd => {
                    stack.pop();
                }

                Event::Scalar(value, _, _, _) => {
                    if let Some((
                        parent_path,
                        Container::Mapping {
                            expect_key,
                            current_key,
                        },
                    )) = stack.last_mut()
                    {
                        if *expect_key {
                            let key = value.into_owned();
                            let full = join_key(parent_path, &key);
                            lines.entry(full).or_insert(line);
                            *current_key = Some(key);
                            *expect_key = false;
                            continue;
                        }
                    }
                    let _ = next_value_path(&mut stack, line, &mut lines);
                }

                Event::Alias(_) => {
                    let _ = next_value_path(&mut stack, line, &mut lines);
                }
            }
        }

        Self { lines }
    }

    pub(crate) fn line_of(&self, path: &str) -> Option<usize> {
        self.lines.get(path).copied()
    }
}

fn next_value_path(
    stack: &mut [(String, Container)],
    line: usize,
    lines: &mut HashMap<String, usize>,
) -> String {
    let Some((parent_path, container)) = stack.last_mut() else {
        return String::new();
    };
    match container {
        Container::Mapping {
            expect_key,
            current_key,
        } => {
            if *expect_key {
                // Complex mapping key (nested sequence/mapping as a key): keep traversal in sync.
                *expect_key = false;
                *current_key = Some("<complex>".to_owned());
                join_key(parent_path, "<complex>")
            } else {
                *expect_key = true;
                let key = current_key.take().unwrap_or_default();
                let path = join_key(parent_path, &key);
                lines.entry(path.clone()).or_insert(line);
                path
            }
        }
        Container::Sequence { index } => {
            let idx = *index;
            *index += 1;
            let path = if parent_path.is_empty() {
                format!("[{idx}]")
            } else {
                format!("{parent_path}[{idx}]")
            };
            lines.entry(path.clone()).or_insert(line);
            path
        }
    }
}

fn join_key(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}.{key}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_nested_keys_and_sequence_items() {
        let yaml = "\
info:
  name: Login
http:
  method: POST
  unknownField: true
runtime:
  scripts:
    - type: before-request
      code: console.log(1)
    - type: after-response
      code: bru.setVar('a', 'b')
";
        let index = YamlLineIndex::build(yaml);
        assert_eq!(index.line_of("info"), Some(1));
        assert_eq!(index.line_of("info.name"), Some(2));
        assert_eq!(index.line_of("http.unknownField"), Some(5));
        assert_eq!(index.line_of("runtime.scripts[0]"), Some(8));
        assert_eq!(index.line_of("runtime.scripts[0].code"), Some(9));
        assert_eq!(index.line_of("runtime.scripts[1]"), Some(10));
        assert_eq!(index.line_of("runtime.scripts[1].code"), Some(11));
    }
}
