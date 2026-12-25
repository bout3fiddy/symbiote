use serde_json::{Value, json};

pub(super) fn tools_schema(can_test: bool) -> Value {
    let mut tools = reading();
    let listed = tools.as_array_mut().expect("tool list");
    listed.extend(can_test.then(run_test));
    assert_eq!(listed.len(), 2 + usize::from(can_test));
    assert!(listed.iter().all(|tool| tool["type"] == "function"));
    tools
}

fn reading() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read_page",
                "description": concat!(
                    "Read a file by its path or catalog slot index: 32 KiB from its start, ",
                    "or 8 KiB from a byte offset, such as one found by search_code."
                ),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "read": {
                            "type": "string",
                            "description": "Path of the file, or its catalog slot index."
                        },
                        "offset": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Byte offset to start from (default 0)."
                        }
                    },
                    "required": ["read"],
                    "additionalProperties": false
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "search_code",
                "description": concat!(
                    "Search catalog files for exact text. Without an exact hit, one|two finds ",
                    "lines with either, and one.*two lines with both in that order."
                ),
                "parameters": {
                    "type": "object",
                    "properties": {
                        "search": {
                            "type": "string",
                            "description": "Substring to search for."
                        },
                        "ignore_case": {
                            "type": "boolean",
                            "description": "Case-insensitive match."
                        },
                        "slot": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Optional single catalog slot index."
                        },
                        "prefix": {
                            "type": "string",
                            "description": "Optional path prefix filter."
                        },
                        "skip": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Optional number of earlier hits to skip."
                        }
                    },
                    "required": ["search"],
                    "additionalProperties": false
                }
            }
        }
    ])
}

fn run_test() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "run_test",
            "description": concat!(
                "Run one complete test file beside target against the unchanged code, in the ",
                "project's own sandbox. Returns its exit code, up to 12 KiB of output, and a ",
                "verdict: whether it would count as a proof, and if not, why."
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "source": {
                        "type": "string",
                        "description": "Complete source of the test file, as probe_format asks."
                    },
                    "target": {
                        "type": "string",
                        "description": concat!(
                            "Path of the source file the test stands beside, the one the finding ",
                            "names as target. Without it the test stands at probe_path."
                        )
                    }
                },
                "required": ["source"],
                "additionalProperties": false
            }
        }
    })
}
