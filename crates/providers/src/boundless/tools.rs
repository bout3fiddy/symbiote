use serde_json::{Value, json};

pub(super) fn tools_schema() -> Value {
    json!([{
        "type": "function",
        "function": {
            "name": "run",
            "description": concat!(
                "Run a command line in your own copy of the project, with bash, in its root. ",
                "Returns the exit code and the output, of a long one the beginning and the end. ",
                "Call it up to 8 times in one reply for all that does not wait for another answer."
            ),
            "parameters": {
                "type": "object",
                "properties": {
                    "command": {
                        "type": "string",
                        "description": "One command or a whole script."
                    },
                    "seconds": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 900,
                        "description": "When to end it, 120 if left out."
                    }
                },
                "required": ["command"],
                "additionalProperties": false
            }
        }
    }])
}
