use serde_json::{Value, json};

pub(super) fn tools_schema() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "read_page",
                "description": "Read a 32 KiB UTF-8 page from a catalog file by slot index.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "read": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Catalog slot index from catalog."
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
                    "Search across catalog files for an exact or ",
                    "case-insensitive substring."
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
