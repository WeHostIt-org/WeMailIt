//! The mail commands against `api/openapi.json`.
//!
//! Each mail command stands for one server operation (`OPERATIONS`). For each
//! one, serialised examples of its results are checked against that
//! operation's response schema at the status the server would use, with every
//! optional field filled (so a field missing on either side is caught, not only
//! extra ones), and with the optional fields empty. Every error the commands
//! build is checked against `ApiError` (without `status`, which the desktop adds
//! so the web client can map it exactly like an HTTP status).
//!
//! Arguments: ids are integers here and strings on the server (see
//! `wire.rs`), so arguments are compared after turning ids into strings. The
//! `request` object must match the operation's request body schema exactly, and
//! the other top-level arguments must be the operation's path and query
//! parameters, no more and no fewer.
//!
//! The account commands have no server operation (the server adds mail
//! accounts through Mailbox Login): their errors are checked like the mail
//! commands', and the shapes they share with the server (`MailAccountView`,
//! `Endpoint`) against those schemas.
//!
//! The checker is a port of `web/src/api/contract.test.ts`'s.

use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::{json, Map, Value};

use super::calendar as cal;
use super::calendar_meeting as mtg;
use super::calendar_subscribe as csb;
use super::calendar_write as cwr;
use super::contacts as ct;
use super::contacts_lists as cl;
use super::contacts_merge as cm;
use super::contacts_write as cw;
use super::drafts as drf;
use super::error::{CommandError, FieldError};
use super::filters as flt;
use super::mail::MAIL_COMMANDS;
use super::search as sr;
use super::vacation as vac;
use super::wire::*;

const SPEC: &str = include_str!("../../../../../api/openapi.json");

fn spec() -> Value {
    serde_json::from_str(SPEC).expect("api/openapi.json is JSON")
}

/// Command, method, server path, and the success status.
const OPERATIONS: &[(&str, &str, &str, u16)] = &[
    ("mail_accounts", "get", "/mail/accounts", 200),
    (
        "mail_folders",
        "get",
        "/mail/accounts/{accountId}/folders",
        200,
    ),
    (
        "mail_conversations",
        "get",
        "/mail/folders/{folderId}/conversations",
        200,
    ),
    (
        "mail_conversation",
        "get",
        "/mail/conversations/{conversationId}",
        200,
    ),
    ("mail_search", "post", "/mail/search", 200),
    ("mail_body", "get", "/mail/messages/{messageId}/body", 200),
    (
        "mail_load_images",
        "post",
        "/mail/messages/{messageId}/images",
        200,
    ),
    ("mail_limits", "get", "/mail/limits", 200),
    (
        "mail_sync_account",
        "post",
        "/mail/accounts/{accountId}/sync",
        200,
    ),
    (
        "mail_set_flags",
        "post",
        "/mail/folders/{folderId}/flags",
        200,
    ),
    ("mail_move", "post", "/mail/folders/{folderId}/move", 200),
    ("mail_send", "post", "/mail/accounts/{accountId}/send", 200),
    (
        "mail_sent_copy",
        "get",
        "/mail/accounts/{accountId}/sent-copies/{idempotencyKey}",
        200,
    ),
    ("mail_sync_settings", "get", "/mail/sync-settings", 200),
    ("mail_set_sync_settings", "put", "/mail/sync-settings", 200),
    ("mail_sync_status", "get", "/mail/sync-status", 200),
    (
        "mail_filters",
        "get",
        "/mail/accounts/{accountId}/filters",
        200,
    ),
    (
        "mail_save_filters",
        "put",
        "/mail/accounts/{accountId}/filters",
        200,
    ),
    (
        "mail_apply_filter",
        "post",
        "/mail/accounts/{accountId}/filters/apply",
        200,
    ),
    (
        "mail_vacation",
        "get",
        "/mail/accounts/{accountId}/vacation",
        200,
    ),
    (
        "mail_save_vacation",
        "put",
        "/mail/accounts/{accountId}/vacation",
        200,
    ),
    ("mail_address_books", "get", "/mail/address-books", 200),
    (
        "mail_contacts_sync",
        "post",
        "/mail/accounts/{accountId}/contacts/sync",
        200,
    ),
    (
        "mail_contacts_sync_status",
        "get",
        "/mail/accounts/{accountId}/contacts/sync",
        200,
    ),
    ("mail_contacts_query", "post", "/mail/contacts/query", 200),
    ("mail_contact", "get", "/mail/contacts/{contactId}", 200),
    (
        "mail_contacts_complete",
        "post",
        "/mail/contacts/complete",
        200,
    ),
    (
        "mail_contacts_senders",
        "post",
        "/mail/contacts/senders",
        200,
    ),
    (
        "mail_contacts_forget_recent",
        "post",
        "/mail/contacts/recent/forget",
        200,
    ),
    (
        "mail_contacts_recipients",
        "post",
        "/mail/contacts/recipients",
        200,
    ),
    (
        "mail_contact_create",
        "post",
        "/mail/address-books/{bookId}/contacts",
        200,
    ),
    (
        "mail_contact_update",
        "put",
        "/mail/contacts/{contactId}",
        200,
    ),
    (
        "mail_contact_copy",
        "post",
        "/mail/contacts/{contactId}/copy",
        200,
    ),
    ("mail_contacts_delete", "post", "/mail/contacts/delete", 200),
    (
        "mail_contacts_deleted",
        "get",
        "/mail/contacts/deleted",
        200,
    ),
    (
        "mail_contacts_restore",
        "post",
        "/mail/contacts/deleted/restore",
        200,
    ),
    ("mail_contacts_export", "post", "/mail/contacts/export", 200),
    (
        "mail_list_create",
        "post",
        "/mail/address-books/{bookId}/lists",
        200,
    ),
    ("mail_list_update", "put", "/mail/lists/{listId}", 200),
    ("mail_list_copy", "post", "/mail/lists/{listId}/copy", 200),
    (
        "mail_list_undo",
        "post",
        "/mail/list-changes/{changeId}/undo",
        200,
    ),
    (
        "mail_contact_lists",
        "get",
        "/mail/contacts/{contactId}/lists",
        200,
    ),
    (
        "mail_contact_duplicates",
        "get",
        "/mail/accounts/{accountId}/contact-duplicates",
        200,
    ),
    (
        "mail_hide_duplicates",
        "post",
        "/mail/contact-duplicates/hidden",
        200,
    ),
    (
        "mail_merge_preview",
        "post",
        "/mail/contact-merges/preview",
        200,
    ),
    ("mail_merge_contacts", "post", "/mail/contact-merges", 200),
    (
        "mail_merge_finish",
        "post",
        "/mail/contact-merges/{mergeId}/finish",
        200,
    ),
    (
        "mail_merge_undo",
        "post",
        "/mail/contact-merges/{mergeId}/undo",
        200,
    ),
    ("mail_calendars", "get", "/mail/calendars", 200),
    (
        "mail_calendar_sync",
        "post",
        "/mail/accounts/{accountId}/calendars/sync",
        200,
    ),
    (
        "mail_calendar_sync_status",
        "get",
        "/mail/accounts/{accountId}/calendars/sync",
        200,
    ),
    (
        "mail_calendar_set_shown",
        "post",
        "/mail/calendars/{calendarId}/shown",
        200,
    ),
    ("mail_calendar_events", "get", "/mail/calendars/events", 200),
    (
        "mail_calendar_event",
        "get",
        "/mail/calendars/events/{eventId}",
        200,
    ),
    (
        "mail_calendar_search",
        "post",
        "/mail/calendars/search",
        200,
    ),
    (
        "mail_calendar_event_editor",
        "get",
        "/mail/calendars/events/{eventId}/editor",
        200,
    ),
    (
        "mail_calendar_event_create",
        "post",
        "/mail/calendars/{calendarId}/events",
        200,
    ),
    (
        "mail_calendar_event_update",
        "put",
        "/mail/calendars/events/{eventId}",
        200,
    ),
    (
        "mail_calendar_event_delete",
        "post",
        "/mail/calendars/events/{eventId}/delete",
        200,
    ),
    (
        "mail_calendar_event_transfer",
        "post",
        "/mail/calendars/events/{eventId}/transfer",
        200,
    ),
    (
        "mail_calendar_event_split",
        "post",
        "/mail/calendars/events/{eventId}/split",
        200,
    ),
    (
        "mail_calendar_transfers",
        "get",
        "/mail/calendars/transfers",
        200,
    ),
    (
        "mail_calendar_transfer_resolve",
        "post",
        "/mail/calendars/transfers/{transferId}",
        200,
    ),
    (
        "mail_calendar_deleted",
        "get",
        "/mail/calendars/deleted",
        200,
    ),
    (
        "mail_calendar_restore",
        "post",
        "/mail/calendars/deleted/restore",
        200,
    ),
    (
        "mail_calendar_settings",
        "get",
        "/mail/calendar-settings",
        200,
    ),
    (
        "mail_calendar_set_settings",
        "put",
        "/mail/calendar-settings",
        200,
    ),
    (
        "mail_calendar_reminders",
        "get",
        "/mail/calendars/reminders",
        200,
    ),
    (
        "mail_calendar_reminder_state",
        "post",
        "/mail/calendars/reminders/state",
        204,
    ),
    (
        "mail_calendar_subscribe",
        "post",
        "/mail/accounts/{accountId}/calendars/subscriptions",
        200,
    ),
    (
        "mail_calendar_subscription_refresh",
        "post",
        "/mail/calendars/{calendarId}/subscription/refresh",
        200,
    ),
    (
        "mail_calendar_subscription_update",
        "put",
        "/mail/calendars/{calendarId}/subscription",
        200,
    ),
    (
        "mail_calendar_subscription_remove",
        "delete",
        "/mail/calendars/{calendarId}/subscription",
        204,
    ),
    (
        "mail_calendar_subscription_restore",
        "post",
        "/mail/calendars/{calendarId}/subscription/restore",
        200,
    ),
    (
        "mail_calendar_subscriptions_removed",
        "get",
        "/mail/calendars/subscriptions/removed",
        200,
    ),
    (
        "mail_calendar_import_read",
        "post",
        "/mail/calendars/{calendarId}/import",
        200,
    ),
    (
        "mail_calendar_import_preview",
        "post",
        "/mail/calendars/imports/{token}/preview",
        200,
    ),
    (
        "mail_calendar_import_events",
        "post",
        "/mail/calendars/imports/{token}/events",
        200,
    ),
    (
        "mail_calendar_import_forget",
        "delete",
        "/mail/calendars/imports/{token}",
        204,
    ),
    (
        "mail_calendar_export",
        "post",
        "/mail/calendars/{calendarId}/export",
        200,
    ),
    (
        "mail_calendar_event_answer",
        "post",
        "/mail/calendars/events/{eventId}/answer",
        200,
    ),
    (
        "mail_calendar_free_busy",
        "post",
        "/mail/calendars/{calendarId}/free-busy",
        200,
    ),
    (
        "mail_message_invitation",
        "get",
        "/mail/messages/{messageId}/invitation",
        200,
    ),
    (
        "mail_message_invitation_answer",
        "post",
        "/mail/messages/{messageId}/invitation/answer",
        200,
    ),
    (
        "mail_message_invitation_update",
        "post",
        "/mail/messages/{messageId}/invitation/update",
        200,
    ),
    (
        "mail_message_invitation_remove",
        "post",
        "/mail/messages/{messageId}/invitation/remove",
        200,
    ),
    (
        "mail_message_invitation_add",
        "post",
        "/mail/messages/{messageId}/invitation/add",
        200,
    ),
    (
        "mail_drafts_folder",
        "get",
        "/mail/accounts/{accountId}/drafts-folder",
        200,
    ),
    (
        "mail_set_drafts_folder",
        "post",
        "/mail/accounts/{accountId}/drafts-folder",
        200,
    ),
    (
        "mail_save_draft",
        "post",
        "/mail/accounts/{accountId}/drafts",
        200,
    ),
    (
        "mail_open_draft",
        "get",
        "/mail/messages/{messageId}/draft",
        200,
    ),
    (
        "mail_choose_draft_copy",
        "post",
        "/mail/messages/{messageId}/draft/choose",
        200,
    ),
    (
        "mail_save_draft_to_sent",
        "post",
        "/mail/messages/{messageId}/draft/save-to-sent",
        200,
    ),
    (
        "mail_pictures",
        "get",
        "/mail/messages/{messageId}/pictures",
        200,
    ),
    (
        "mail_trust_sender",
        "post",
        "/mail/messages/{messageId}/trusted-sender",
        200,
    ),
    ("mail_trusted_senders", "get", "/mail/trusted-senders", 200),
    (
        "mail_remove_trusted_sender",
        "delete",
        "/mail/trusted-senders/{senderId}",
        204,
    ),
    ("mail_tags", "get", "/mail/tags", 200),
    ("mail_tag_create", "post", "/mail/tags", 200),
    ("mail_tag_change", "put", "/mail/tags/{tagId}", 200),
    ("mail_tag_remove", "post", "/mail/tags/{tagId}/remove", 200),
    (
        "mail_tag_restore",
        "post",
        "/mail/tags/{tagId}/restore",
        200,
    ),
    ("mail_tag_adopt", "post", "/mail/tags/adopt", 200),
    ("mail_tags_common", "post", "/mail/tags/common", 200),
    (
        "mail_tag_mail",
        "post",
        "/mail/folders/{folderId}/tags",
        200,
    ),
    (
        "mail_folder_tag_rules",
        "get",
        "/mail/folders/{folderId}/tag-rules",
        200,
    ),
    (
        "mail_tag_conversations",
        "get",
        "/mail/tags/{tagId}/conversations",
        200,
    ),
    ("mail_tag_places", "get", "/mail/tags/{tagId}/places", 200),
    ("mail_search_server", "post", "/mail/search/server", 200),
    (
        "mail_search_server_open",
        "post",
        "/mail/search/server/open",
        200,
    ),
    ("mail_saved_searches", "get", "/mail/saved-searches", 200),
    (
        "mail_saved_search_create",
        "post",
        "/mail/saved-searches",
        200,
    ),
    (
        "mail_saved_search_change",
        "put",
        "/mail/saved-searches/{savedSearchId}",
        200,
    ),
    (
        "mail_saved_search_remove",
        "post",
        "/mail/saved-searches/{savedSearchId}/remove",
        200,
    ),
    (
        "mail_saved_search_restore",
        "post",
        "/mail/saved-searches/{savedSearchId}/restore",
        200,
    ),
    ("mail_signatures", "get", "/mail/signatures", 200),
    (
        "mail_signature",
        "get",
        "/mail/signatures/{signatureId}",
        200,
    ),
    ("mail_signature_create", "post", "/mail/signatures", 200),
    (
        "mail_signature_save",
        "put",
        "/mail/signatures/{signatureId}",
        200,
    ),
    (
        "mail_signature_remove",
        "post",
        "/mail/signatures/{signatureId}/remove",
        200,
    ),
    (
        "mail_signature_restore",
        "post",
        "/mail/signatures/{signatureId}/restore",
        200,
    ),
    (
        "mail_signature_defaults",
        "put",
        "/mail/signature-defaults",
        200,
    ),
    (
        "mail_signature_settings",
        "put",
        "/mail/signature-settings",
        200,
    ),
    ("mail_templates", "get", "/mail/templates", 200),
    ("mail_template", "get", "/mail/templates/{templateId}", 200),
    (
        "mail_template_file",
        "get",
        "/mail/templates/{templateId}/files/{fileId}",
        200,
    ),
    ("mail_template_create", "post", "/mail/templates", 200),
    (
        "mail_template_save",
        "put",
        "/mail/templates/{templateId}",
        200,
    ),
    (
        "mail_template_remove",
        "post",
        "/mail/templates/{templateId}/remove",
        200,
    ),
    (
        "mail_template_restore",
        "post",
        "/mail/templates/{templateId}/restore",
        200,
    ),
    ("mail_scheduled", "get", "/mail/scheduled", 200),
    (
        "mail_schedule_send",
        "post",
        "/mail/accounts/{accountId}/scheduled",
        200,
    ),
    (
        "mail_scheduled_pause",
        "post",
        "/mail/scheduled/{scheduledId}/pause",
        200,
    ),
    (
        "mail_scheduled_time",
        "put",
        "/mail/scheduled/{scheduledId}/time",
        200,
    ),
    (
        "mail_scheduled_send_now",
        "post",
        "/mail/scheduled/{scheduledId}/send-now",
        200,
    ),
    (
        "mail_scheduled_keep",
        "post",
        "/mail/scheduled/{scheduledId}/keep-as-draft",
        200,
    ),
    ("mail_snoozed", "get", "/mail/snoozed", 200),
    (
        "mail_snooze",
        "post",
        "/mail/folders/{folderId}/snooze",
        200,
    ),
    (
        "mail_snooze_time",
        "put",
        "/mail/snoozed/{snoozeId}/time",
        200,
    ),
    (
        "mail_snooze_wake",
        "post",
        "/mail/snoozed/{snoozeId}/wake",
        200,
    ),
    (
        "mail_snoozed_folder",
        "get",
        "/mail/accounts/{accountId}/snoozed-folder",
        200,
    ),
    (
        "mail_set_snoozed_folder",
        "put",
        "/mail/accounts/{accountId}/snoozed-folder",
        200,
    ),
];

struct Checker {
    spec: Value,
}

impl Checker {
    fn new() -> Self {
        Self { spec: spec() }
    }

    fn resolve<'a>(&'a self, schema: &'a Value) -> &'a Value {
        match schema.get("$ref").and_then(Value::as_str) {
            Some(r) => {
                let name = r.trim_start_matches("#/components/schemas/");
                let target = &self.spec["components"]["schemas"][name];
                assert!(!target.is_null(), "unknown schema {r}");
                self.resolve(target)
            }
            None => schema,
        }
    }

    /// `allOf` (a flattened struct): one object with the parts' properties.
    fn all_of(&self, parts: &[Value]) -> Value {
        let mut properties = Map::new();
        let mut required = Vec::new();
        for part in parts.iter().map(|p| self.resolve(p)) {
            if let Some(p) = part.get("properties").and_then(Value::as_object) {
                properties.extend(p.clone());
            }
            if let Some(r) = part.get("required").and_then(Value::as_array) {
                required.extend(r.iter().cloned());
            }
        }
        serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": required,
        })
    }

    fn operation(&self, method: &str, path: &str) -> &Value {
        let op = &self.spec["paths"][path][method];
        assert!(!op.is_null(), "{method} {path} is not in api/openapi.json");
        op
    }

    /// Problems with `value` against `schema`. `strict`: properties outside the
    /// schema are problems. `complete`: so are properties of the schema that
    /// the value leaves out.
    fn check(&self, value: &Value, schema: &Value, path: &str, complete: bool) -> Vec<String> {
        let schema = self.resolve(schema);
        if let Some(parts) = schema.get("allOf").and_then(Value::as_array) {
            return self.check(value, &self.all_of(parts), path, complete);
        }
        if let Some(options) = schema.get("oneOf").and_then(Value::as_array) {
            let matching = options
                .iter()
                .filter(|s| self.check(value, s, path, complete).is_empty())
                .count();
            return if matching == 1 {
                Vec::new()
            } else {
                vec![format!(
                    "{path}: matches {matching} of the oneOf alternatives"
                )]
            };
        }
        let mut problems = Vec::new();
        if let Some(ty) = schema.get("type") {
            let allowed: Vec<&str> = match ty {
                Value::Array(list) => list.iter().filter_map(Value::as_str).collect(),
                Value::String(s) => vec![s.as_str()],
                _ => Vec::new(),
            };
            let actual = type_of(value);
            let integer_as_number = actual == "integer" && allowed.contains(&"number");
            if !allowed.contains(&actual) && !integer_as_number {
                return vec![format!(
                    "{path}: expected {}, got {actual}",
                    allowed.join("|")
                )];
            }
        }
        if let Some(options) = schema.get("enum").and_then(Value::as_array) {
            if !options.contains(value) {
                problems.push(format!("{path}: {value} is not one of {options:?}"));
            }
        }
        if let Some(n) = value.as_f64() {
            if schema
                .get("minimum")
                .and_then(Value::as_f64)
                .is_some_and(|m| n < m)
            {
                problems.push(format!("{path}: below minimum"));
            }
            if schema
                .get("maximum")
                .and_then(Value::as_f64)
                .is_some_and(|m| n > m)
            {
                problems.push(format!("{path}: above maximum"));
            }
        }
        if let (Value::Array(items), Some(item_schema)) = (value, schema.get("items")) {
            for (i, item) in items.iter().enumerate() {
                problems.extend(self.check(item, item_schema, &format!("{path}[{i}]"), complete));
            }
        }
        if let Value::Object(object) = value {
            let empty = Map::new();
            let properties = schema
                .get("properties")
                .and_then(Value::as_object)
                .unwrap_or(&empty);
            for name in schema
                .get("required")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !object.contains_key(name) {
                    problems.push(format!("{path}.{name}: required"));
                }
            }
            for (name, v) in object {
                match properties.get(name) {
                    Some(property) => {
                        problems.extend(self.check(
                            v,
                            property,
                            &format!("{path}.{name}"),
                            complete,
                        ));
                    }
                    None => problems.push(format!("{path}.{name}: not in the contract")),
                }
            }
            if complete {
                for name in properties.keys() {
                    if !object.contains_key(name) {
                        problems.push(format!("{path}.{name}: in the contract, never sent"));
                    }
                }
            }
        }
        problems
    }

    /// Problems with a result of `command` at `status`.
    fn result(&self, command: &str, status: u16, value: &Value, complete: bool) -> Vec<String> {
        let (_, method, path, _) = op_of(command);
        let op = self.operation(method, path);
        let response = &op["responses"][status.to_string()];
        if response.is_null() {
            return vec![format!("{command}: status {status} not listed for {path}")];
        }
        let schema = &response["content"]["application/json"]["schema"];
        if schema.is_null() {
            return vec![format!("{command}: {path} {status} has no JSON body")];
        }
        self.check(value, schema, &format!("{command} {status}"), complete)
    }

    /// Problems with arguments of `command` (ids already made strings).
    fn arguments(&self, command: &str, args: &Value, complete: bool) -> Vec<String> {
        let (_, method, path, _) = op_of(command);
        let op = self.operation(method, path);
        let mut problems = Vec::new();
        let Value::Object(object) = args else {
            return vec![format!("{command}: arguments are not an object")];
        };
        let params: Vec<&Value> = op
            .get("parameters")
            .and_then(Value::as_array)
            .map_or_else(Vec::new, |list| list.iter().collect());
        let body_schema = &op["requestBody"]["content"]["application/json"]["schema"];
        // A file sent as a `text/calendar` body comes as the argument `text`.
        let text_body = !op["requestBody"]["content"]["text/calendar"].is_null();
        if text_body && !object.get("text").is_some_and(Value::is_string) {
            problems.push(format!("{command}: lacks the text {path} takes"));
        }
        match (object.get("request"), body_schema.is_null()) {
            (Some(request), false) => problems.extend(self.check(
                request,
                body_schema,
                &format!("{command} request"),
                complete,
            )),
            (None, true) => {}
            (Some(_), true) => problems.push(format!("{command}: takes a body {path} does not")),
            (None, false) => problems.push(format!("{command}: lacks the body {path} takes")),
        }
        for (name, value) in object {
            if name == "request" || (text_body && name == "text") {
                continue;
            }
            let Some(param) = params.iter().find(|p| argument_name(p) == *name) else {
                problems.push(format!("{command}.{name}: not a parameter of {path}"));
                continue;
            };
            // An absent query parameter is sent as null.
            if value.is_null() && param["required"] != true {
                continue;
            }
            problems.extend(self.check(
                value,
                &param["schema"],
                &format!("{command}.{name}"),
                false,
            ));
        }
        for param in params {
            let name = argument_name(param);
            let given = object.get(&name).is_some_and(|v| !v.is_null());
            if !given && (param["required"] == true || complete) {
                problems.push(format!("{command}.{name}: parameter of {path} not given"));
            }
        }
        problems
    }
}

/// The argument a parameter comes as: its own name, except that a header
/// such as `X-File-Name` comes as `fileName`.
fn argument_name(param: &Value) -> String {
    let name = param["name"].as_str().unwrap_or_default();
    if param["in"] != "header" {
        return name.to_owned();
    }
    let bare = name.strip_prefix("X-").unwrap_or(name);
    let mut out = String::new();
    for (i, word) in bare.split('-').enumerate() {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            if i == 0 {
                out.extend(first.to_lowercase());
            } else {
                out.extend(first.to_uppercase());
            }
            out.extend(chars.flat_map(char::to_lowercase));
        }
    }
    out
}

fn op_of(command: &str) -> (&'static str, &'static str, &'static str, u16) {
    *OPERATIONS
        .iter()
        .find(|(c, ..)| *c == command)
        .unwrap_or_else(|| panic!("{command} has no operation"))
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Ids as the server takes them: every integer under a key ending in `Id` or
/// `Ids`, or named `ids`, becomes a string.
fn ids_as_strings(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                if key.ends_with("Id") || key.ends_with("Ids") || key == "ids" {
                    stringify_ints(v);
                } else {
                    ids_as_strings(v);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(ids_as_strings),
        _ => {}
    }
}

fn stringify_ints(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_i64() => *value = Value::String(n.to_string()),
        Value::Array(items) => items.iter_mut().for_each(stringify_ints),
        _ => {}
    }
}

fn to_value(value: impl Serialize) -> Value {
    serde_json::to_value(value).unwrap()
}

fn drifts(problems: &[String]) -> bool {
    !problems.is_empty()
}

fn assert_clean(problems: &[String]) {
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

// ---------------------------------------------------------------------------
// Examples
// ---------------------------------------------------------------------------

fn address(name: Option<&str>) -> MailAddressView {
    MailAddressView {
        name: name.map(str::to_owned),
        address: "ada@example.com".into(),
    }
}

fn folder(full: bool) -> MailFolderView {
    MailFolderView {
        id: "3".into(),
        account_id: "1".into(),
        name: "INBOX".into(),
        delimiter: full.then(|| "/".into()),
        role: full.then_some(MailFolderRole::Inbox),
        selectable: true,
        total_count: 2,
        unread_count: 1,
        last_synced_at: full.then_some(1_700_000_000),
    }
}

fn summary(full: bool) -> ConversationSummaryView {
    ConversationSummaryView {
        id: "9".into(),
        subject: full.then(|| "Hello".into()),
        participants: vec![address(full.then_some("Ada"))],
        message_count: 2,
        unread_count: 1,
        flagged: false,
        answered: full,
        forwarded: false,
        has_attachments: full,
        latest_date: full.then_some(1_700_000_000),
        snippet: full.then(|| "Hi".into()),
        keywords: if full {
            vec!["finance".into()]
        } else {
            Vec::new()
        },
        draft: full.then(|| DraftEntryView {
            message_id: "15".into(),
            subject: Some("Plans".into()),
            to: vec![address(Some("Bea"))],
            sent: Some(DraftSentView::KeptHere),
            sent_copy_missing: true,
        }),
    }
}

/// With `full`, also a draft Save To Sent put in Sent (`in_sent`).
fn summaries(full: bool) -> Vec<ConversationSummaryView> {
    let mut items = vec![summary(full)];
    if full {
        let mut in_sent = summary(true);
        if let Some(d) = in_sent.draft.as_mut() {
            d.sent = Some(DraftSentView::InSent);
            d.sent_copy_missing = false;
        }
        items.push(in_sent);
    }
    items
}

fn message(full: bool) -> MailMessageView {
    MailMessageView {
        id: "11".into(),
        folder_id: "3".into(),
        date: full.then_some(1_700_000_000),
        subject: full.then(|| "Hello".into()),
        from: vec![address(full.then_some("Ada"))],
        to: vec![address(None)],
        cc: Vec::new(),
        flags: MailFlagsView {
            seen: true,
            answered: false,
            flagged: full,
            draft: false,
            forwarded: full,
            keywords: if full {
                vec!["finance".into()]
            } else {
                Vec::new()
            },
        },
        has_attachments: full,
        has_invitation: full.then_some(true),
        snippet: full.then(|| "Hi".into()),
        size: 1234,
    }
}

fn search_page(full: bool) -> SearchPageView {
    SearchPageView {
        items: vec![SearchResultView {
            id: "9".into(),
            account_id: "1".into(),
            folder_id: "3".into(),
            subject: full.then(|| "Hello".into()),
            participants: vec![address(full.then_some("Ada"))],
            message_count: 1,
            unread_count: 0,
            flagged: full,
            answered: false,
            forwarded: full,
            has_attachments: false,
            latest_date: full.then_some(1_700_000_000),
            snippet: full.then(|| "Hi".into()),
            keywords: if full {
                vec!["finance".into()]
            } else {
                Vec::new()
            },
            matched_messages: 1,
            folder_count: 1,
        }],
        total: 1,
        offset: 0,
        limit: 50,
        accounts: if full {
            vec![SearchedAccountView {
                account_id: "1".into(),
                folders: 4,
                unsynced_folders: 1,
                synced_up_to: Some(1_700_000_000),
                last_synced: Some(1_700_000_100),
                stored_messages: 12_400,
                server_messages: Some(30_000),
                sync_state: Some("connected".into()),
                sync_state_at: Some(1_700_000_100),
            }]
        } else {
            Vec::new()
        },
    }
}

fn saved_search(full: bool) -> sr::SavedSearchView {
    sr::SavedSearchView {
        id: "7".into(),
        name: "Invoices".into(),
        query: sr::SavedSearchQueryView {
            text: "invoice".into(),
            scope: if full {
                sr::SavedSearchScopeView::Folder
            } else {
                sr::SavedSearchScopeView::AllAccounts
            },
            account_id: full.then(|| sr::IdText::Text("1".into())),
            folder_id: full.then(|| sr::IdText::Text("3".into())),
            include_junk_and_trash: full,
            from: full.then(|| "ada".into()),
            sent_to: full.then(|| "bob".into()),
            subject: full.then(|| "plan".into()),
            date_preset: full.then(|| "last7Days".into()),
            after: full.then(|| "2026-01-01".into()),
            before: full.then(|| "2026-02-01".into()),
            has_attachment: full,
            unread: full,
            flagged: full,
            tags: if full {
                vec!["finance".into()]
            } else {
                Vec::new()
            },
            folders: if full {
                vec![sr::IdText::Text("3".into())]
            } else {
                Vec::new()
            },
        },
        created_at: 1_700_000_000,
        updated_at: 1_700_000_000,
        removed_at: full.then_some(1_700_000_100),
    }
}

fn server_search(full: bool) -> sr::ServerSearchView {
    sr::ServerSearchView {
        hits: vec![sr::ServerSearchHitView {
            account_id: "1".into(),
            folder_id: "3".into(),
            uidvalidity: 1000,
            uid: 7,
            message_id: full.then(|| "11".into()),
            conversation_id: full.then(|| "9".into()),
            received: full.then_some(1_700_000_000),
            date: full.then_some(1_700_000_000),
            subject: full.then(|| "Hello".into()),
            from: vec![address(full.then_some("Ada"))],
            to: if full {
                vec![address(None)]
            } else {
                Vec::new()
            },
            unread: full,
            flagged: full,
            has_attachments: full,
            snippet: full.then(|| "Hi".into()),
        }],
        matched: 1,
        more: full,
        complete: !full,
        folders: vec![sr::ServerSearchFolderView {
            folder_id: "3".into(),
            outcome: "searched".into(),
            matched: full.then_some(1),
        }],
    }
}

fn body(full: bool) -> MessageBodyView {
    MessageBodyView {
        message_id: "11".into(),
        text: full.then(|| "Hi".into()),
        has_html: full,
        html: full.then_some(MessageHtmlView {
            status: MessageHtmlStatus::Ready,
            remote_images_blocked: 2,
            images_removed: 1,
        }),
        attachments: vec![MailAttachmentView {
            index: 0,
            // As the real views give it: a Content-ID only on an inline picture.
            content_id: full.then(|| "0123456789abcdef0123456789abcdef@wemailit".into()),
            filename: full.then(|| "a.png".into()),
            content_type: if full { "image/png" } else { "application/pdf" }.into(),
            size: 10,
            inline: full,
            forwardable: true,
        }],
    }
}

fn action_report(full: bool) -> ActionReportView {
    ActionReportView {
        folder_id: "3".into(),
        target_folder_id: full.then(|| "5".into()),
        done: 1,
        failed: 0,
        unknown: 0,
        results: vec![ActionResultView {
            message_id: "11".into(),
            outcome: ActionOutcomeView::Done,
            moved_to_message_id: full.then(|| "21".into()),
            // A real answer has these after a flag change only; every field is
            // filled here so its shape is checked against the contract.
            was_seen: full.then_some(false),
            was_flagged: full.then_some(true),
            was_tagged: full.then_some(false),
        }],
    }
}

fn sent_copy(full: bool) -> SentCopyView {
    if full {
        SentCopyView {
            status: SentCopyStatus::Saved,
            folder_id: Some("4".into()),
            message_id: Some("30".into()),
            draft_removal: Some(DraftRemovalView::Removing),
        }
    } else {
        SentCopyView::status(SentCopyStatus::Pending)
    }
}

fn send_result(full: bool) -> SendResultView {
    SendResultView {
        message_id: "abc@example.com".into(),
        accepted: vec!["ada@example.com".into()],
        rejected: if full {
            vec![RejectedRecipientView {
                address: "bob@example.com".into(),
                code: 550,
                reason: "No such user".into(),
            }]
        } else {
            Vec::new()
        },
        sent_copy: sent_copy(full),
        replayed: false,
    }
}

/// A rule with every kind of condition and action.
fn filter_rule() -> flt::FilterRule {
    use flt::{FilterAction as A, FilterCondition as C, FilterTextOp as T};
    flt::FilterRule {
        id: "r1".into(),
        name: "Invoices".into(),
        enabled: true,
        match_kind: flt::FilterMatch::Any,
        conditions: vec![
            C::From {
                op: T::Contains,
                value: "billing@".into(),
            },
            C::ToOrCc {
                op: T::Is,
                value: "me@example.org".into(),
            },
            C::Subject {
                op: T::BeginsWith,
                value: "Invoice".into(),
            },
            C::Header {
                header: "List-Id".into(),
                op: T::EndsWith,
                value: ".example".into(),
            },
            C::Header {
                header: "X-Tag".into(),
                op: T::MatchesPattern,
                value: "a*".into(),
            },
            C::Size {
                op: flt::FilterSizeOp::LargerThan,
                amount: 10,
                unit: flt::FilterSizeUnit::Mb,
            },
            C::Size {
                op: flt::FilterSizeOp::SmallerThan,
                amount: 5,
                unit: flt::FilterSizeUnit::Kb,
            },
            C::HasAttachment {},
        ],
        actions: vec![
            A::MoveTo {
                folder: "Invoices".into(),
            },
            A::CopyTo {
                folder: "Archive".into(),
            },
            A::MarkRead {},
            A::Flag {},
            A::MoveToTrash {
                folder: "Trash".into(),
            },
            A::ForwardTo {
                address: "a@example.net".into(),
            },
        ],
        stop: true,
    }
}

fn filters_view(full: bool) -> flt::FiltersView {
    let account = wemailit_core::AccountId(1);
    let host = "mail.example.org".to_owned();
    if !full {
        return flt::FiltersView::new(account, host, flt::FiltersStatus::Unavailable);
    }
    flt::FiltersView {
        version: Some("none".into()),
        editable: true,
        rules: vec![filter_rule()],
        code: vec!["# wemailit:rule {}\nif true {\n  keep;\n}".into()],
        port: 4190,
        custom_server: true,
        made_elsewhere: Some(flt::MadeElsewhereView {
            script_name: "roundcube".into(),
            reason: flt::ElsewhereReason::NewerFormat,
            format_version: Some(9),
            text: Some("keep;".into()),
            forwards_mail: true,
        }),
        scripts: vec![flt::FilterScriptView {
            name: "wemailit".into(),
            active: true,
        }],
        attachments: true,
        max_redirects: Some(1),
        forward_limit: Some(flt::ForwardLimitView {
            forwarding_rules: 2,
            max_redirects: 1,
        }),
        ..flt::FiltersView::new(account, host, flt::FiltersStatus::Ready)
    }
}

fn filter_apply_result(full: bool, outcome: flt::FilterApplyOutcome) -> flt::FilterApplyResult {
    flt::FilterApplyResult {
        outcome,
        folder_id: "3".into(),
        folder_name: "INBOX".into(),
        total: 40,
        scanned: 40,
        matched: 12,
        changed: if full { 12 } else { 0 },
        failed: u32::from(full),
        remaining: 0,
        partly_changed: u32::from(full),
        cap: 1000,
        not_applied: if full {
            vec![
                flt::FilterNotApplied::ForwardTo,
                flt::FilterNotApplied::CopyTo,
            ]
        } else {
            Vec::new()
        },
        header: full.then(|| "List-Id".into()),
        missing_folder: full.then(|| "Receipts".into()),
    }
}

/// A vacation reply view: every optional field filled (`full`), or none.
fn vacation_view(full: bool) -> vac::VacationView {
    let reply = vac::VacationReplyView {
        enabled: true,
        start_date: full.then(|| "2026-12-21".to_owned()),
        end_date: full.then(|| "2027-01-03".to_owned()),
        time_zone: full.then(|| "Europe/Berlin".to_owned()),
        time_zone_known: true,
        subject: "Away".into(),
        message: "I am away.".into(),
        days: 7,
        addresses: vec!["ada@example.org".into()],
    };
    vac::VacationView {
        account_id: "1".into(),
        host: "mail.example.org".into(),
        port: 4190,
        custom_server: full,
        status: flt::FiltersStatus::Ready,
        version: full.then(|| "none".to_owned()),
        supported: true,
        dates: full,
        editable: full,
        vacation: full.then_some(reply),
        code: full.then(|| "# wemailit:vacation {}\nif true {\n  keep;\n}".to_owned()),
        made_elsewhere: full.then(|| flt::MadeElsewhereView {
            script_name: "sogo".into(),
            reason: flt::ElsewhereReason::NotWemailit,
            format_version: Some(3),
            text: Some("vacation \"x\";".into()),
            forwards_mail: false,
        }),
        found: full.then(|| vac::ForeignVacationView {
            readable: true,
            subject: Some("Out".into()),
            days: Some(5),
            addresses: vec!["ada@example.org".into()],
            message: Some("Back soon.".into()),
            start_date: Some("2026-07-01".into()),
            end_date: Some("2026-07-14".into()),
        }),
        main_address: "ada@example.org".into(),
        addresses: vec!["ada@example.org".into()],
        limits: vac::VacationLimitsView::current(),
    }
}

fn filters_save_result(full: bool) -> flt::FiltersSaveResult {
    if !full {
        return flt::FiltersSaveResult::outcome(flt::FiltersSaveOutcome::ChangedElsewhere);
    }
    flt::FiltersSaveResult {
        filters: Some(filters_view(true)),
        warnings: true,
        missing_extensions: vec!["mime".into()],
        over_quota: true,
        script_name: Some("wemailit-previous".into()),
        ..flt::FiltersSaveResult::outcome(flt::FiltersSaveOutcome::Saved)
    }
}

fn label(kind: &str, custom: bool) -> ct::LabelView {
    ct::LabelView {
        kind: kind.into(),
        custom: custom.then(|| "Studio".into()),
    }
}

/// A contacts sync: every optional field filled (`full`), or idle.
fn contacts_sync(full: bool, outcome: ct::ContactsOutcomeName) -> ct::ContactsSyncView {
    ct::ContactsSyncView {
        state: if full {
            ct::ContactsSyncStateName::Finished
        } else {
            ct::ContactsSyncStateName::Idle
        },
        contacts: 3,
        started_at: full.then_some(1_700_000_000),
        finding: false,
        books_done: 1,
        books_total: 2,
        finished_at: full.then_some(1_700_000_010),
        outcome: full.then_some(outcome),
        complete: full,
        tried: if full {
            vec![ct::TriedView {
                url: "https://mail.example.com/.well-known/carddav".into(),
                reason: "not_found".into(),
            }]
        } else {
            Vec::new()
        },
        reason: full.then(|| "unreachable".into()),
        limit: full.then(|| "account".into()),
        error_code: full.then(|| "busy".into()),
        error_message: full.then(|| "Busy.".into()),
        running: full,
        background: full,
        last_synced_at: full.then_some(1_700_000_010),
    }
}

fn contact_summary(full: bool) -> ct::ContactSummaryView {
    ct::ContactSummaryView {
        id: "21".into(),
        book_id: "4".into(),
        account_id: "1".into(),
        name: "Mira Okafor".into(),
        listed_name: "Okafor, Mira".into(),
        letter: "O".into(),
        email: full.then(|| "mira@example.com".into()),
        company: String::new(),
        read_only: full,
        list: full,
        members: if full { 2 } else { 0 },
    }
}

fn contact_view(full: bool) -> ct::ContactView {
    ct::ContactView {
        summary: contact_summary(full),
        book_name: "Personal".into(),
        card: full.then(|| ct::CardView {
            version: "4.0".into(),
            old_version: false,
            formatted_name: "Mira Okafor".into(),
            name: ct::NamePartsView {
                family: "Okafor".into(),
                given: "Mira".into(),
                additional: String::new(),
                prefix: String::new(),
                suffix: String::new(),
            },
            nickname: String::new(),
            company: "Okafor Design".into(),
            title: "Designer".into(),
            emails: vec![ct::CardEmailView {
                label: label("work", false),
                address: "mira@example.com".into(),
            }],
            phones: vec![ct::CardPhoneView {
                label: label("custom", true),
                text: "+44 20 7946 0958".into(),
                dial: Some("+442079460958".into()),
            }],
            addresses: vec![ct::CardAddressView {
                label: label("home", false),
                street: "1 High Street".into(),
                locality: "London".into(),
                region: String::new(),
                code: "N1".into(),
                country: "United Kingdom".into(),
            }],
            birthday: Some(ct::BirthdayView {
                year: Some(1990),
                month: 4,
                day: 2,
            }),
            websites: vec!["https://example.com/".into()],
            note: "Met at the fair.".into(),
            has_photo: true,
            photo: Some("data:image/png;base64,iVBORw0KGgo=".into()),
            photo_problem: Some("too_large".into()),
            unknown_count: 1,
            unknown: vec!["X-SOMETHING".into()],
        }),
        unreadable: full.then(|| "encoding".into()),
        revision: full.then(|| "\"etag-1\"".into()),
        editable: !full,
        not_editable: full.then(|| "read_only_book".into()),
        fields: full.then(fields_view),
        locked_fields: if full {
            vec!["note".into()]
        } else {
            Vec::new()
        },
        list: full.then(|| ct::ListView {
            members: vec![
                ct::ListMemberView {
                    contact_id: Some("22".into()),
                    name: "Quinn".into(),
                    address: None,
                    key: Some("c:quinn-1".into()),
                },
                ct::ListMemberView {
                    contact_id: None,
                    name: String::new(),
                    address: Some("team@example.org".into()),
                    key: None,
                },
            ],
            not_found: 1,
            nested: 1,
            more: 0,
        }),
    }
}

/// The editor's fields of a card (`fields` and `merged`).
fn fields_view() -> ct::ContactFieldsView {
    ct::ContactFieldsView {
        given: "Mira".into(),
        family: "Okafor".into(),
        additional: String::new(),
        nickname: String::new(),
        company: "Okafor Design".into(),
        title: "Designer".into(),
        emails: vec![ct::FieldEntryView {
            label: label("work", false),
            value: "mira@example.com".into(),
        }],
        phones: vec![ct::FieldEntryView {
            label: label("custom", true),
            value: "+44 20 7946 0958".into(),
        }],
        addresses: vec![ct::AddressEntryView {
            label: label("home", false),
            street: "1 High Street".into(),
            locality: "London".into(),
            region: String::new(),
            code: "N1".into(),
            country: "United Kingdom".into(),
        }],
        birthday: Some(ct::BirthdayView {
            year: None,
            month: 4,
            day: 2,
        }),
        website: "https://example.com/".into(),
        note: "Met at the fair.".into(),
    }
}

fn fields_request(full: bool) -> cw::ContactFieldsRequest {
    let label = |kind: &str| cw::LabelRequest {
        kind: kind.into(),
        custom: (kind == "custom").then(|| "Studio".into()),
    };
    if !full {
        return cw::ContactFieldsRequest {
            given: "Mira".into(),
            ..cw::ContactFieldsRequest::default()
        };
    }
    cw::ContactFieldsRequest {
        given: "Mira".into(),
        family: "Okafor".into(),
        additional: "Ada".into(),
        nickname: "Mi".into(),
        company: "Okafor Design".into(),
        title: "Designer".into(),
        emails: vec![cw::EntryRequest {
            label: label("work"),
            value: "mira@example.com".into(),
        }],
        phones: vec![cw::EntryRequest {
            label: label("custom"),
            value: "+44 20 7946 0958".into(),
        }],
        addresses: vec![cw::AddressRequest {
            label: label("home"),
            street: "1 High Street".into(),
            locality: "London".into(),
            region: "Greater London".into(),
            code: "N1".into(),
            country: "United Kingdom".into(),
        }],
        birthday: Some(cw::BirthdayRequest {
            year: Some(1990),
            month: 4,
            day: 2,
        }),
        website: "https://example.com/".into(),
        note: "Met at the fair.".into(),
    }
}

fn save_view(full: bool, outcome: &'static str) -> cw::ContactSaveView {
    cw::ContactSaveView {
        outcome,
        contact: full.then(|| contact_view(true)),
        kept: full,
        merged: full.then(fields_view),
    }
}

/// Results of the contacts change commands (`mail_contacts_export` answers
/// the desktop's own `{ saved, count, skipped }`; see
/// `export_answers_what_the_server_view_counts`).
#[allow(clippy::too_many_lines)] // one result per command
fn contacts_write_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        all.extend([
            (
                "mail_contact_create",
                200,
                to_value(save_view(full, "saved")),
                full,
            ),
            (
                "mail_contact_update",
                200,
                to_value(save_view(full, "changed")),
                full,
            ),
            (
                "mail_contact_copy",
                200,
                to_value(save_view(full, "saved")),
                full,
            ),
            (
                "mail_contacts_delete",
                200,
                to_value(cw::DeleteResultsView {
                    results: vec![cw::DeleteResultView {
                        id: "21".into(),
                        outcome: "deleted",
                        deleted_id: full.then(|| "5".into()),
                    }],
                }),
                full,
            ),
            (
                "mail_contacts_deleted",
                200,
                to_value(cw::DeletedContactsView {
                    items: vec![cw::DeletedContactView {
                        id: "5".into(),
                        name: "Mira Okafor".into(),
                        email: full.then(|| "mira@example.com".into()),
                        book_id: "4".into(),
                        book_name: "Personal".into(),
                        account: "1".into(),
                        deleted_at: 1_700_000_000,
                        list: full,
                        merge_id: full.then(|| "8".into()),
                        merge_kept: full,
                        merge_unfinished: full,
                    }],
                }),
                full,
            ),
            (
                "mail_contacts_restore",
                200,
                to_value(cw::RestoreResultsView {
                    results: vec![cw::RestoreResultView {
                        id: "5".into(),
                        outcome: "restored",
                        contact_id: full.then(|| "22".into()),
                    }],
                }),
                full,
            ),
        ]);
    }
    // Every outcome is one the contract knows.
    for outcome in ["saved", "changed", "gone"] {
        all.push((
            "mail_contact_update",
            200,
            to_value(save_view(false, outcome)),
            false,
        ));
    }
    for outcome in [
        "deleted",
        "changed",
        "gone",
        "unavailable",
        "not_tried",
        "copy_not_kept",
    ] {
        let view = cw::DeleteResultsView {
            results: vec![cw::DeleteResultView {
                id: "21".into(),
                outcome,
                deleted_id: None,
            }],
        };
        all.push(("mail_contacts_delete", 200, to_value(view), false));
    }
    for outcome in [
        "restored",
        "exists",
        "book_gone",
        "unavailable",
        "not_tried",
    ] {
        let view = cw::RestoreResultsView {
            results: vec![cw::RestoreResultView {
                id: "5".into(),
                outcome,
                contact_id: None,
            }],
        };
        all.push(("mail_contacts_restore", 200, to_value(view), false));
    }
    all.extend(list_results());
    all.extend(merge_results());
    all
}

fn list_save(full: bool, outcome: &'static str) -> cl::ListSaveView {
    cl::ListSaveView {
        outcome,
        contact: full.then(|| contact_view(true)),
        kept: full,
        undo_id: full.then(|| "9".into()),
    }
}

/// Results of the list commands.
fn list_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        all.extend([
            (
                "mail_list_create",
                200,
                to_value(list_save(full, "saved")),
                full,
            ),
            (
                "mail_list_update",
                200,
                to_value(list_save(full, "saved")),
                full,
            ),
            (
                "mail_list_copy",
                200,
                to_value(list_save(full, "saved")),
                full,
            ),
            (
                "mail_list_undo",
                200,
                to_value(list_save(full, "changed")),
                full,
            ),
            (
                "mail_contact_lists",
                200,
                to_value(cl::ContactListsView {
                    lists: vec![cl::ContactListView {
                        list: contact_view(true).summary,
                        member_key: full.then(|| "c:mira-1".into()),
                    }],
                }),
                full,
            ),
        ]);
    }
    for outcome in ["saved", "changed", "gone"] {
        all.push((
            "mail_list_update",
            200,
            to_value(list_save(false, outcome)),
            false,
        ));
    }
    all
}

fn list_arguments() -> Vec<(&'static str, Value)> {
    let members = || {
        vec![
            cl::ListMemberRequest {
                contact_id: Some(21),
                address: None,
                name: None,
            },
            cl::ListMemberRequest {
                contact_id: None,
                address: Some("pat@example.org".into()),
                name: Some("Pat".into()),
            },
        ]
    };
    vec![
        (
            "mail_list_create",
            json!({
                "bookId": 4,
                "request": to_value(cl::CreateListRequest { name: "Crew".into(), members: members() }),
            }),
        ),
        (
            "mail_list_update",
            json!({
                "listId": 30,
                "request": to_value(cl::UpdateListRequest {
                    revision: Some("\"etag-1\"".into()),
                    name: Some("Crew".into()),
                    add: members(),
                    remove: vec!["c:mira-1".into()],
                }),
            }),
        ),
        (
            "mail_list_copy",
            json!({
                "listId": 30,
                "request": to_value(cl::CopyListRequest { book_id: 4 }),
            }),
        ),
        ("mail_list_undo", json!({ "changeId": 9 })),
        ("mail_contact_lists", json!({ "contactId": 21 })),
    ]
}

fn contacts_write_arguments() -> Vec<(&'static str, Value)> {
    vec![
        (
            "mail_contact_create",
            json!({
                "bookId": 4,
                "request": to_value(cw::CreateContactRequest { fields: fields_request(true) }),
            }),
        ),
        (
            "mail_contact_update",
            json!({
                "contactId": 21,
                "request": to_value(cw::UpdateContactRequest {
                    revision: "\"etag-1\"".into(),
                    base: fields_request(true),
                    fields: fields_request(true),
                }),
            }),
        ),
        (
            "mail_contact_copy",
            json!({
                "contactId": 21,
                "request": to_value(cw::CopyContactRequest { book_id: 4 }),
            }),
        ),
        (
            "mail_contacts_delete",
            json!({ "request": to_value(cw::IdsRequest { ids: vec![21, 22] }) }),
        ),
        ("mail_contacts_deleted", to_value(NoArgs {})),
        (
            "mail_contacts_restore",
            json!({ "request": to_value(cw::IdsRequest { ids: vec![5] }) }),
        ),
        (
            "mail_contacts_export",
            json!({
                "request": to_value(cw::ExportRequest { ids: Some(vec![21]), book_id: Some(4) }),
            }),
        ),
    ]
    .into_iter()
    .chain(list_arguments())
    .chain(merge_arguments())
    .collect()
}

/// Results of the merge commands.
fn merge_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        let run = cm::MergeResultView {
            outcome: "merged",
            merge_id: full.then(|| "12".into()),
            contact: full.then(|| contact_view(true)),
            steps: vec![
                cm::MergeStepView {
                    kind: "save",
                    name: "Ben Castillo".into(),
                    state: "done",
                    reason: None,
                },
                cm::MergeStepView {
                    kind: "list",
                    name: "Family".into(),
                    state: "skipped",
                    reason: full.then_some("read_only"),
                },
            ],
            finished: full,
            unknown_added: 1,
            changed: if full {
                vec![contact_view(true)]
            } else {
                Vec::new()
            },
        };
        all.extend([
            (
                "mail_contact_duplicates",
                200,
                to_value(cm::DuplicatesView {
                    groups: vec![cm::DuplicateGroupView {
                        reason: "email",
                        likely: true,
                        value: "ben@castillo.example".into(),
                        contacts: vec![cm::DuplicateContactView {
                            contact: contact_view(true).summary,
                            book_name: "Personal".into(),
                            phone: full.then(|| "+1 415 555 0134".into()),
                            changed: full.then(|| "2026-10-03".into()),
                        }],
                        more: 0,
                        hidden: false,
                    }],
                    hidden: 1,
                    compared: 2,
                    not_compared: 0,
                    books: 1,
                    synced_at: full.then_some(1_790_000_000),
                }),
                full,
            ),
            (
                "mail_hide_duplicates",
                200,
                to_value(cm::HideDuplicatesView { changed: 1 }),
                full,
            ),
            (
                "mail_merge_preview",
                200,
                to_value(cm::MergePreviewView {
                    sides: vec![cm::MergeSideView {
                        contact: contact_view(true),
                        lists: vec![contact_view(true).summary],
                        personal: true,
                        changed: full.then(|| "2026-10-03".into()),
                    }],
                    keep_id: "21".into(),
                    blocked: full.then_some("read_only"),
                }),
                full,
            ),
            ("mail_merge_contacts", 200, to_value(run.clone()), full),
            ("mail_merge_finish", 200, to_value(run), full),
            (
                "mail_merge_undo",
                200,
                to_value(cm::MergeUndoView {
                    parts: vec![cm::UndoPartView {
                        kind: "delete",
                        name: "Benjamin Castillo".into(),
                        state: "restored",
                    }],
                }),
                full,
            ),
        ]);
    }
    all
}

fn merge_arguments() -> Vec<(&'static str, Value)> {
    vec![
        (
            "mail_contact_duplicates",
            json!({ "accountId": 1, "hidden": true, "contactId": 21 }),
        ),
        (
            "mail_hide_duplicates",
            json!({ "request": to_value(cm::HideDuplicatesRequest { contact_ids: vec![21, 22], hide: true }) }),
        ),
        (
            "mail_merge_preview",
            json!({ "request": to_value(cm::MergePreviewRequest { contact_ids: vec![21, 22] }) }),
        ),
        (
            "mail_merge_contacts",
            json!({
                "request": to_value(cm::MergeContactsRequest {
                    keep_id: 21,
                    other_ids: vec![22],
                    revisions: vec![cm::MergeRevisionRequest {
                        contact_id: 21,
                        revision: "\"etag-1\"".into(),
                    }],
                    choices: cm::MergeChoicesRequest {
                        name_id: Some(22),
                        nickname_id: Some(21),
                        company_id: Some(22),
                        birthday_id: Some(22),
                        note_id: Some(21),
                        both_notes: true,
                        photo_id: Some(22),
                    },
                    copy_only: true,
                }),
            }),
        ),
        ("mail_merge_finish", json!({ "mergeId": 12 })),
        ("mail_merge_undo", json!({ "mergeId": 12 })),
    ]
}

#[allow(clippy::too_many_lines)] // one result per contacts command
fn contacts_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        all.extend([
            (
                "mail_address_books",
                200,
                to_value(ct::AddressBooksView {
                    accounts: vec![ct::AccountBooksView {
                        account_id: "1".into(),
                        books: vec![ct::AddressBookView {
                            id: "4".into(),
                            account_id: "1".into(),
                            name: "Personal".into(),
                            read_only: full,
                            personal: !full,
                            contacts: 3,
                            last_synced_at: full.then_some(1_700_000_000),
                        }],
                        sync: contacts_sync(full, ct::ContactsOutcomeName::Synced),
                    }],
                }),
                full,
            ),
            (
                "mail_contacts_sync",
                200,
                to_value(contacts_sync(full, ct::ContactsOutcomeName::NoneFound)),
                full,
            ),
            (
                "mail_contacts_sync_status",
                200,
                to_value(contacts_sync(full, ct::ContactsOutcomeName::Failed)),
                full,
            ),
            (
                "mail_contacts_query",
                200,
                to_value(ct::ContactPageView {
                    items: vec![contact_summary(full)],
                    total: 1,
                    offset: 0,
                    limit: 200,
                }),
                full,
            ),
            ("mail_contact", 200, to_value(contact_view(full)), full),
            (
                "mail_contacts_complete",
                200,
                to_value(ct::CompletionView {
                    contacts: vec![ct::CompletionContactView {
                        contact_id: "21".into(),
                        name: "Mira Okafor".into(),
                        address: "mira@example.com".into(),
                        label: full.then(|| label("work", false)),
                        book_name: "Personal".into(),
                        last_sent_at: full.then_some(1_700_000_000),
                    }],
                    lists: vec![ct::CompletionListView {
                        contact_id: "23".into(),
                        name: "Team".into(),
                        members: 2,
                        book_name: "Personal".into(),
                    }],
                    recent: vec![ct::RecentAddressView {
                        address: "quinn@example.org".into(),
                        name: full.then(|| "Quinn".into()),
                        last_sent_at: 1_700_000_000,
                    }],
                }),
                full,
            ),
            (
                "mail_contacts_senders",
                200,
                to_value(ct::SendersView {
                    senders: vec![ct::SenderMatchView {
                        address: "mira@example.com".into(),
                        saved: full.then(|| ct::SavedSenderView {
                            contact_id: "21".into(),
                            name: "Mira Okafor".into(),
                            book_name: "Personal".into(),
                            read_only: full,
                        }),
                        name_clash: full.then(|| ct::NameClashView {
                            contact_id: "21".into(),
                            name: "Mira Okafor".into(),
                            addresses: vec!["mira@example.com".into()],
                        }),
                    }],
                }),
                full,
            ),
            (
                "mail_contacts_forget_recent",
                200,
                to_value(ct::ForgottenView { forgotten: 1 }),
                full,
            ),
            (
                "mail_contacts_recipients",
                200,
                to_value(ct::RecipientsView {
                    recipients: vec![ct::RecipientView {
                        name: "Mira Okafor".into(),
                        address: "mira@example.com".into(),
                    }],
                    without_address: 1,
                    not_found: 0,
                    nested: 1,
                    more: 2,
                    truncated: full,
                }),
                full,
            ),
        ]);
    }
    // Every state and outcome is one the contract knows.
    for outcome in [
        ct::ContactsOutcomeName::Synced,
        ct::ContactsOutcomeName::NoneFound,
        ct::ContactsOutcomeName::SignInRefused,
        ct::ContactsOutcomeName::Unavailable,
        ct::ContactsOutcomeName::TooLargeToKeep,
        ct::ContactsOutcomeName::Failed,
    ] {
        all.push((
            "mail_contacts_sync_status",
            200,
            to_value(contacts_sync(true, outcome)),
            true,
        ));
    }
    let mut running = contacts_sync(false, ct::ContactsOutcomeName::Synced);
    running.state = ct::ContactsSyncStateName::Running;
    all.push(("mail_contacts_sync", 200, to_value(running), false));
    all
}

fn calendar_sync(full: bool, outcome: cal::CalendarOutcomeName) -> cal::CalendarSyncView {
    cal::CalendarSyncView {
        state: if full {
            cal::CalendarSyncStateName::Finished
        } else {
            cal::CalendarSyncStateName::Idle
        },
        events: 3,
        started_at: full.then_some(1_700_000_000),
        finding: false,
        calendars_done: 1,
        calendars_total: 2,
        finished_at: full.then_some(1_700_000_010),
        outcome: full.then_some(outcome),
        complete: full,
        tried: if full {
            vec![ct::TriedView {
                url: "https://mail.example.com/.well-known/caldav".into(),
                reason: "not_found".into(),
            }]
        } else {
            Vec::new()
        },
        reason: full.then(|| "unreachable".into()),
        limit: full.then(|| "account".into()),
        error_code: full.then(|| "busy".into()),
        error_message: full.then(|| "Busy.".into()),
        running: full,
        background: full,
        last_synced_at: full.then_some(1_700_000_010),
        failed_calendars: if full { vec!["8".into()] } else { Vec::new() },
    }
}

fn calendar_view(full: bool) -> cal::CalendarView {
    cal::CalendarView {
        id: "7".into(),
        account_id: "1".into(),
        name: "Work".into(),
        color_index: 2,
        server_color: full.then(|| "#3366cc".into()),
        read_only: full,
        shown: true,
        events: 4,
        last_synced_at: full.then_some(1_700_000_000),
        subscription: full.then(|| subscription_view(true)),
    }
}

fn subscription_view(full: bool) -> csb::SubscriptionView {
    csb::SubscriptionView {
        host: "calendar.example.net".into(),
        refresh: "daily".into(),
        fetched_at: full.then_some(1_700_000_000),
        failing_since: full.then_some(1_700_086_400),
        problem: full.then(|| "unreachable".into()),
        problem_message: full.then(|| "The site did not answer.".into()),
        left_out: u32::from(full),
    }
}

/// The results of the subscription and import commands.
fn subscribe_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        let mut subscribed = calendar_view(full);
        subscribed.subscription = Some(subscription_view(full));
        let preview = csb::ImportPreviewView {
            token: "0123456789abcdef0123456789abcdef".into(),
            file_name: "plans.ics".into(),
            calendar_id: "7".into(),
            events: vec![csb::ImportEventView {
                uid: "offsite-9".into(),
                summary: "Team Offsite".into(),
                location: "Harbour House".into(),
                start: 1_700_000_000,
                end: 1_700_005_400,
                all_day: full,
                start_date: full.then(|| "2026-11-18".into()),
                repeats: full,
                people: 3,
                state: "new".into(),
            }],
            left_out: 0,
        };
        all.extend([
            (
                "mail_calendar_subscribe",
                200,
                to_value(csb::SubscribeView {
                    outcome: if full { "subscribed" } else { "refused" }.into(),
                    calendar: full.then(|| subscribed.clone()),
                    problem: full.then(|| "private_address".into()),
                    message: full
                        .then(|| "Only https addresses on the internet can be used.".into()),
                }),
                full,
            ),
            (
                "mail_calendar_subscription_refresh",
                200,
                to_value(csb::RefreshView {
                    calendar: subscribed.clone(),
                    problem: full.then(|| "timed_out".into()),
                    message: full.then(|| "The site did not answer within 20 seconds.".into()),
                }),
                full,
            ),
            (
                "mail_calendar_subscription_update",
                200,
                to_value(&subscribed),
                full,
            ),
            (
                "mail_calendar_subscription_restore",
                200,
                to_value(&subscribed),
                full,
            ),
            (
                "mail_calendar_subscriptions_removed",
                200,
                to_value(csb::RemovedSubscriptionsView {
                    subscriptions: vec![csb::RemovedSubscriptionView {
                        id: "7".into(),
                        account_id: "1".into(),
                        name: "UK Holidays".into(),
                        host: "calendar.example.net".into(),
                        events: 12,
                        removed_at: 1_700_000_000,
                    }],
                }),
                full,
            ),
            ("mail_calendar_import_read", 200, to_value(&preview), full),
            (
                "mail_calendar_import_preview",
                200,
                to_value(&preview),
                full,
            ),
            (
                "mail_calendar_import_events",
                200,
                to_value(csb::ImportAddedView {
                    results: vec![csb::ImportResultView {
                        uid: "offsite-9".into(),
                        result: "added".into(),
                    }],
                    problem: full.then(|| "The calendar server did not answer.".into()),
                }),
                full,
            ),
        ]);
    }
    all
}

/// The arguments of the subscription and import commands.
fn subscribe_arguments() -> Vec<(&'static str, Value)> {
    vec![
        (
            "mail_calendar_subscribe",
            to_value(csb::AccountRequestArgs {
                account_id: 1,
                request: csb::SubscribeRequest {
                    address: "webcal://calendar.example.net/holidays.ics".into(),
                    name: Some("UK Holidays".into()),
                    refresh: Some("weekly".into()),
                },
            }),
        ),
        (
            "mail_calendar_subscription_refresh",
            to_value(csb::CalendarArgs { calendar_id: 7 }),
        ),
        (
            "mail_calendar_subscription_update",
            to_value(csb::CalendarBodyArgs {
                calendar_id: 7,
                request: csb::UpdateSubscriptionRequest {
                    name: Some("Holidays".into()),
                    refresh: Some("six_hours".into()),
                },
            }),
        ),
        (
            "mail_calendar_subscription_remove",
            to_value(csb::CalendarArgs { calendar_id: 7 }),
        ),
        (
            "mail_calendar_subscription_restore",
            to_value(csb::CalendarArgs { calendar_id: 7 }),
        ),
        ("mail_calendar_subscriptions_removed", to_value(NoArgs {})),
        (
            "mail_calendar_import_read",
            to_value(csb::ImportReadArgs {
                calendar_id: 7,
                file_name: Some("plans.ics".into()),
                text: "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n".into(),
            }),
        ),
        (
            "mail_calendar_import_preview",
            to_value(csb::TokenRequestArgs {
                token: "0123456789abcdef0123456789abcdef".into(),
                request: csb::ImportPreviewRequest { calendar_id: 7 },
            }),
        ),
        (
            "mail_calendar_import_events",
            to_value(csb::TokenRequestArgs {
                token: "0123456789abcdef0123456789abcdef".into(),
                request: csb::ImportEventsRequest {
                    calendar_id: 7,
                    uids: vec!["offsite-9".into()],
                },
            }),
        ),
        (
            "mail_calendar_import_forget",
            to_value(csb::TokenArgs {
                token: "0123456789abcdef0123456789abcdef".into(),
            }),
        ),
        (
            "mail_calendar_export",
            to_value(cwr::CalendarRequestArgs {
                calendar_id: 7,
                request: super::calendar_export::CalendarExportRequest {
                    from: Some("2026-01-01".into()),
                    to: Some("2026-12-31".into()),
                    time_zone: Some("Europe/Berlin".into()),
                },
            }),
        ),
    ]
}

fn person(full: bool) -> cal::PersonView {
    cal::PersonView {
        name: full.then(|| "Mira".into()),
        address: full.then(|| "mira@example.com".into()),
        you: full,
        status: full.then_some(cal::PartStatName::Accepted),
        role: full.then_some(cal::RoleName::Chair),
    }
}

#[allow(clippy::too_many_lines)] // One entry per command.
fn calendar_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        all.extend([
            (
                "mail_calendars",
                200,
                to_value(cal::CalendarsView {
                    found: full,
                    accounts: vec![cal::AccountCalendarsView {
                        account_id: "1".into(),
                        calendars: vec![calendar_view(full)],
                        sync: calendar_sync(full, cal::CalendarOutcomeName::Synced),
                    }],
                }),
                full,
            ),
            (
                "mail_calendar_sync",
                200,
                to_value(calendar_sync(full, cal::CalendarOutcomeName::NoneFound)),
                full,
            ),
            (
                "mail_calendar_sync_status",
                200,
                to_value(calendar_sync(full, cal::CalendarOutcomeName::Failed)),
                full,
            ),
            (
                "mail_calendar_set_shown",
                200,
                to_value(calendar_view(full)),
                full,
            ),
            (
                "mail_calendar_events",
                200,
                to_value(cal::EventRangeView {
                    from: 1_700_000_000,
                    to: 1_700_604_800,
                    time_zone: "Europe/Berlin".into(),
                    occurrences: vec![cal::OccurrenceView {
                        key: "12:1700003600".into(),
                        event_id: "12".into(),
                        calendar_id: "7".into(),
                        account_id: "1".into(),
                        summary: "Stand-up".into(),
                        location: "Room 2".into(),
                        start: 1_700_003_600,
                        end: 1_700_005_400,
                        all_day: full,
                        start_date: full.then(|| "2023-11-14".into()),
                        end_date: full.then(|| "2023-11-15".into()),
                        time_zone: full.then(|| "Europe/Berlin".into()),
                        status: cal::EventStatusName::Tentative,
                        free: full,
                        repeats: full,
                        changed: full,
                        rule_unsupported: full,
                        read_only: full,
                        my_answer: full.then_some(cal::PartStatName::Tentative),
                        declined: full,
                    }],
                    truncated: full,
                }),
                full,
            ),
            (
                "mail_calendar_event",
                200,
                to_value(cal::EventView {
                    id: "12".into(),
                    calendar_id: "7".into(),
                    account_id: "1".into(),
                    calendar_name: "Work".into(),
                    read_only: full,
                    summary: "Stand-up".into(),
                    location: "Room 2".into(),
                    description: "Notes".into(),
                    status: cal::EventStatusName::Cancelled,
                    free: full,
                    start: 1_700_003_600,
                    end: 1_700_005_400,
                    all_day: full,
                    start_date: full.then(|| "2023-11-14".into()),
                    end_date: full.then(|| "2023-11-15".into()),
                    time_zone: full.then(|| "Europe/Berlin".into()),
                    organizer: full.then(|| person(true)),
                    attendees: vec![person(full)],
                    attendees_more: 0,
                    rule: full.then(|| cal::RuleView {
                        frequency: cal::FrequencyName::Weekly,
                        interval: 1,
                        count: Some(10),
                        until: Some(1_710_000_000),
                        until_date: Some("2024-03-09".into()),
                        by_day: vec!["MO".into(), "-1FR".into()],
                        by_month_day: vec![-1],
                        by_month: vec![3],
                        by_set_pos: vec![1],
                    }),
                    rule_unsupported: full,
                    exceptions: 1,
                    changed: full,
                    original_start: full.then_some(1_700_003_600),
                    start_local: full.then(|| "2023-11-14T09:00:00".into()),
                    original_start_local: full.then(|| "2023-11-14".into()),
                    role: if full {
                        cal::MeetingRoleName::Attendee
                    } else {
                        cal::MeetingRoleName::None
                    },
                    my_answer: full.then_some(cal::PartStatName::NeedsAction),
                    declined: false,
                    replies_by: full.then_some(cal::RepliesByName::Wemailit),
                    revision: full.then(|| "\"1\"".into()),
                }),
                full,
            ),
            (
                "mail_calendar_search",
                200,
                to_value(cal::EventSearchView {
                    from: 1_700_000_000,
                    to: 1_763_000_000,
                    now: 1_731_000_000,
                    time_zone: "Europe/Berlin".into(),
                    results: vec![cal::EventSearchHitView {
                        occurrence: cal::OccurrenceView {
                            key: "12@1700003600".into(),
                            event_id: "12".into(),
                            calendar_id: "7".into(),
                            account_id: "1".into(),
                            summary: "Design Review".into(),
                            location: "Room 2".into(),
                            start: 1_700_003_600,
                            end: 1_700_005_400,
                            all_day: full,
                            start_date: full.then(|| "2023-11-14".into()),
                            end_date: full.then(|| "2023-11-15".into()),
                            time_zone: full.then(|| "Europe/Berlin".into()),
                            status: cal::EventStatusName::Confirmed,
                            free: full,
                            repeats: full,
                            changed: full,
                            rule_unsupported: full,
                            read_only: full,
                            my_answer: full.then_some(cal::PartStatName::Accepted),
                            declined: full,
                        },
                        upcoming: full,
                        matched: if full {
                            vec![
                                cal::SearchFieldName::Title,
                                cal::SearchFieldName::Place,
                                cal::SearchFieldName::Notes,
                                cal::SearchFieldName::People,
                            ]
                        } else {
                            vec![cal::SearchFieldName::Notes]
                        },
                        excerpt: full.then(|| "…the annual review…".into()),
                        rule: full.then(|| cal::RuleView {
                            frequency: cal::FrequencyName::Weekly,
                            interval: 2,
                            count: Some(10),
                            until: Some(1_710_000_000),
                            until_date: Some("2024-03-09".into()),
                            by_day: vec!["TU".into()],
                            by_month_day: vec![-1],
                            by_month: vec![3],
                            by_set_pos: vec![1],
                        }),
                    }],
                    truncated: full,
                }),
                full,
            ),
        ]);
    }
    for outcome in [
        cal::CalendarOutcomeName::SignInRefused,
        cal::CalendarOutcomeName::Unavailable,
        cal::CalendarOutcomeName::TooLargeToKeep,
    ] {
        all.push((
            "mail_calendar_sync_status",
            200,
            to_value(calendar_sync(true, outcome)),
            true,
        ));
    }
    let mut running = calendar_sync(false, cal::CalendarOutcomeName::Synced);
    running.state = cal::CalendarSyncStateName::Running;
    running.finding = true;
    all.push(("mail_calendar_sync", 200, to_value(running), false));
    all
}

fn calendar_arguments() -> Vec<(&'static str, Value)> {
    vec![
        ("mail_calendars", to_value(NoArgs {})),
        (
            "mail_calendar_sync",
            to_value(AccountArgs { account_id: 1 }),
        ),
        (
            "mail_calendar_sync_status",
            to_value(AccountArgs { account_id: 1 }),
        ),
        (
            "mail_calendar_set_shown",
            to_value(cal::ShownArgs {
                calendar_id: 7,
                request: cal::ShownRequest { shown: false },
            }),
        ),
        (
            "mail_calendar_events",
            to_value(cal::EventsArgs {
                from: 1_700_000_000,
                to: 1_700_604_800,
                time_zone: "Europe/Berlin".into(),
                show_declined: true,
            }),
        ),
        (
            "mail_calendar_event",
            to_value(cal::EventArgs { event_id: 12 }),
        ),
        (
            "mail_calendar_search",
            to_value(cal::SearchArgs {
                request: cal::SearchRequest {
                    q: Some("review".into()),
                    time_zone: Some("Europe/Berlin".into()),
                    show_declined: true,
                },
            }),
        ),
    ]
}

fn event_fields(full: bool) -> cwr::EventFieldsView {
    cwr::EventFieldsView {
        summary: "Stand-up".into(),
        location: "Room 2".into(),
        description: "Notes".into(),
        all_day: false,
        start_date: "2026-03-30".into(),
        start_time: "09:00".into(),
        end_date: "2026-03-30".into(),
        end_time: "09:15".into(),
        start_zone: full.then(|| "Europe/Berlin".into()),
        end_zone: full.then(|| "Europe/Berlin".into()),
        repeat: if full {
            cwr::RepeatView {
                kind: "rule".into(),
                frequency: Some("weekly".into()),
                interval: Some(1),
                by_day: vec!["MO".into()],
                by_month_day: vec![30],
                until: Some("2026-12-31".into()),
                count: Some(10),
            }
        } else {
            cwr::RepeatView {
                kind: "none".into(),
                ..cwr::RepeatView::default()
            }
        },
        reminder: full.then_some(15),
        free: full,
        attendees: if full {
            vec!["bo@example.com".into()]
        } else {
            Vec::new()
        },
    }
}

fn open_transfer(full: bool) -> cwr::OpenTransferView {
    cwr::OpenTransferView {
        id: "7".into(),
        account: "1".into(),
        from_calendar_id: "4".into(),
        to_calendar_id: "5".into(),
        summary: "Stand-up".into(),
        why: "removal_unanswered".into(),
        place: "both".into(),
        original_event_id: full.then(|| "12".into()),
        event_id: full.then(|| "13".into()),
        can_remove: full,
        deleted_id: full.then(|| "3".into()),
        started_at: 1_700_000_000,
        split_at: full.then_some(1_700_003_600),
    }
}

fn event_editor(full: bool) -> cwr::EventEditorView {
    cwr::EventEditorView {
        event_id: "12".into(),
        series_event_id: full.then(|| "11".into()),
        calendar_id: "7".into(),
        account_id: "1".into(),
        calendar_name: "Work".into(),
        scope: "occurrence".into(),
        occurrence: full.then_some(1_700_003_600),
        revision: full.then(|| "\"1\"".into()),
        editable: !full,
        not_editable: full.then(|| "meeting".into()),
        reason: full.then(|| "Meetings are changed in round three.".into()),
        fields: full.then(|| event_fields(true)),
        locked: if full {
            vec!["calendar".into()]
        } else {
            Vec::new()
        },
        changed_days: if full {
            vec!["2026-04-06".into()]
        } else {
            Vec::new()
        },
        removed_days: 1,
        sends_updates: full,
    }
}

fn calendar_settings_view(full: bool) -> cwr::CalendarSettingsView {
    cwr::CalendarSettingsView {
        timed_reminder: full.then_some(15),
        all_day_reminder: "day_before".into(),
        system_notifications: full,
        sound: full,
        week_start: "monday".into(),
        open_in: "work_week".into(),
        work_days: vec!["MO".into(), "TU".into()],
        work_start: "08:00".into(),
        work_end: "18:00".into(),
        time_zone: full.then(|| "Europe/Berlin".into()),
    }
}

#[allow(clippy::too_many_lines)] // One entry per command.
fn calendar_write_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        let save = cwr::EventSaveView {
            outcome: if full { "changed" } else { "saved" }.into(),
            event_id: full.then(|| "12".into()),
            kept: full,
            current: full.then(|| event_editor(true)),
        };
        all.extend([
            (
                "mail_calendar_event_editor",
                200,
                to_value(event_editor(full)),
                full,
            ),
            ("mail_calendar_event_create", 200, to_value(&save), full),
            ("mail_calendar_event_update", 200, to_value(&save), full),
            (
                "mail_calendar_event_delete",
                200,
                to_value(cwr::EventDeleteView {
                    outcome: "deleted".into(),
                    deleted_id: full.then(|| "3".into()),
                    current: full.then(|| event_editor(false)),
                }),
                full,
            ),
            (
                "mail_calendar_event_transfer",
                200,
                to_value(cwr::EventTransferView {
                    outcome: if full { "half_done" } else { "copied" }.into(),
                    event_id: full.then(|| "13".into()),
                    way: full.then(|| "copy_then_remove".into()),
                    without_people: full,
                    transfer: full.then(|| open_transfer(full)),
                    current: full.then(|| event_editor(false)),
                }),
                full,
            ),
            (
                "mail_calendar_event_split",
                200,
                to_value(cwr::SeriesSplitView {
                    outcome: if full { "half_done" } else { "split" }.into(),
                    event_id: full.then(|| "13".into()),
                    transfer: full.then(|| open_transfer(full)),
                    current: full.then(|| event_editor(false)),
                }),
                full,
            ),
            (
                "mail_calendar_transfers",
                200,
                to_value(cwr::OpenTransfersView {
                    transfers: vec![open_transfer(full)],
                }),
                full,
            ),
            (
                "mail_calendar_transfer_resolve",
                200,
                to_value(cwr::TransferResolvedView {
                    outcome: if full { "open" } else { "closed" }.into(),
                    transfer: full.then(|| open_transfer(full)),
                }),
                full,
            ),
            (
                "mail_calendar_deleted",
                200,
                to_value(cwr::DeletedEventsView {
                    items: vec![cwr::DeletedEventView {
                        id: "3".into(),
                        summary: "Stand-up".into(),
                        start: 1_700_003_600,
                        all_day: full,
                        start_date: full.then(|| "2023-11-14".into()),
                        calendar_id: "7".into(),
                        calendar_name: "Work".into(),
                        account: "1".into(),
                        deleted_at: 1_700_000_000,
                        people: if full { 3 } else { 0 },
                        invited: full,
                        your_answer: full.then_some(cal::PartStatName::Declined),
                        answers_by_wemailit: full,
                    }],
                }),
                full,
            ),
            (
                "mail_calendar_restore",
                200,
                to_value(cwr::EventRestoresView {
                    results: vec![cwr::EventRestoreView {
                        id: "3".into(),
                        outcome: "restored".into(),
                        event_id: full.then(|| "12".into()),
                    }],
                }),
                full,
            ),
            (
                "mail_calendar_settings",
                200,
                to_value(calendar_settings_view(full)),
                full,
            ),
            (
                "mail_calendar_set_settings",
                200,
                to_value(calendar_settings_view(full)),
                full,
            ),
            (
                "mail_calendar_reminders",
                200,
                to_value(cwr::RemindersView {
                    items: vec![cwr::ReminderView {
                        key: "12@1700003600".into(),
                        event_id: "12".into(),
                        occurrence: 1_700_003_600,
                        calendar_id: "7".into(),
                        calendar_name: "Work".into(),
                        summary: "Stand-up".into(),
                        location: "Room 2".into(),
                        start: 1_700_003_600,
                        end: 1_700_005_400,
                        all_day: full,
                        start_date: full.then(|| "2023-11-14".into()),
                        alarm_at: 1_700_002_700,
                        snoozed: full,
                    }],
                }),
                full,
            ),
        ]);
    }
    all
}

#[allow(clippy::too_many_lines)] // one entry per calendar write command
fn calendar_write_arguments() -> Vec<(&'static str, Value)> {
    vec![
        (
            "mail_calendar_event_editor",
            to_value(cwr::EditorArgs {
                event_id: 12,
                occurrence: Some(1_700_003_600),
            }),
        ),
        (
            "mail_calendar_event_create",
            to_value(cwr::CalendarRequestArgs {
                calendar_id: 7,
                request: cwr::CreateEventRequest {
                    fields: event_fields(true),
                },
            }),
        ),
        (
            "mail_calendar_event_update",
            to_value(cwr::EventRequestArgs {
                event_id: 12,
                request: cwr::UpdateEventRequest {
                    occurrence: Some(1_700_003_600),
                    revision: "\"1\"".into(),
                    base: event_fields(true),
                    fields: event_fields(true),
                },
            }),
        ),
        (
            "mail_calendar_event_delete",
            to_value(cwr::EventRequestArgs {
                event_id: 12,
                request: cwr::DeleteEventRequest {
                    occurrence: Some(1_700_003_600),
                    series: false,
                    revision: "\"1\"".into(),
                    tell: false,
                },
            }),
        ),
        (
            "mail_calendar_event_transfer",
            to_value(cwr::EventRequestArgs {
                event_id: 12,
                request: cwr::TransferEventRequest {
                    calendar_id: 5,
                    mode: "move".into(),
                    revision: Some("\"1\"".into()),
                },
            }),
        ),
        (
            "mail_calendar_event_split",
            to_value(cwr::EventRequestArgs {
                event_id: 12,
                request: cwr::SplitSeriesRequest {
                    occurrence: 1_700_003_600,
                    revision: "\"1\"".into(),
                    base: event_fields(true),
                    fields: event_fields(true),
                },
            }),
        ),
        ("mail_calendar_transfers", to_value(NoArgs {})),
        (
            "mail_calendar_transfer_resolve",
            to_value(cwr::ResolveTransferArgs {
                transfer_id: 7,
                request: cwr::ResolveTransferRequest {
                    choice: "check".into(),
                },
            }),
        ),
        ("mail_calendar_deleted", to_value(NoArgs {})),
        (
            "mail_calendar_restore",
            to_value(cwr::RequestArgs {
                request: cwr::DeletedIdsRequest {
                    ids: vec![3],
                    invite_again: true,
                },
            }),
        ),
        ("mail_calendar_settings", to_value(NoArgs {})),
        (
            "mail_calendar_set_settings",
            to_value(cwr::RequestArgs {
                request: calendar_settings_view(true),
            }),
        ),
        (
            "mail_calendar_reminders",
            to_value(cal::EventsArgs {
                from: 1_700_000_000,
                to: 1_700_086_400,
                time_zone: "Europe/Berlin".into(),
                show_declined: false,
            }),
        ),
        (
            "mail_calendar_reminder_state",
            to_value(cwr::RequestArgs {
                request: cwr::ReminderStateRequest {
                    event_id: 12,
                    occurrence: 1_700_003_600,
                    action: "snooze".into(),
                    until: Some(1_700_003_000),
                },
            }),
        ),
    ]
}

fn contacts_arguments() -> Vec<(&'static str, Value)> {
    vec![
        ("mail_address_books", to_value(NoArgs {})),
        (
            "mail_contacts_sync",
            to_value(AccountArgs { account_id: 1 }),
        ),
        (
            "mail_contacts_sync_status",
            to_value(AccountArgs { account_id: 1 }),
        ),
        (
            "mail_contacts_query",
            to_value(ct::QueryArgs {
                request: ct::ContactQueryRequest {
                    show: ct::ContactShowName::People,
                    q: "mira".into(),
                    account_id: Some(1),
                    book_id: Some(4),
                    sort: ct::ContactSortName::LastName,
                    offset: 0,
                    limit: Some(50),
                },
            }),
        ),
        ("mail_contact", to_value(ct::ContactArgs { contact_id: 21 })),
        (
            "mail_contacts_complete",
            to_value(ct::CompleteArgs {
                request: ct::CompleteRequest {
                    q: "mi".into(),
                    limit: Some(8),
                },
            }),
        ),
        (
            "mail_contacts_senders",
            to_value(ct::SendersArgs {
                request: ct::SendersRequest {
                    senders: vec![ct::SenderRequest {
                        address: "mira@example.com".into(),
                        name: Some("Mira".into()),
                    }],
                },
            }),
        ),
        (
            "mail_contacts_forget_recent",
            to_value(ct::ForgetArgs {
                request: ct::ForgetRecentRequest {
                    address: Some("quinn@example.org".into()),
                    all: false,
                },
            }),
        ),
        (
            "mail_contacts_recipients",
            to_value(ct::RecipientsArgs {
                request: ct::RecipientsRequest { ids: vec![21, 23] },
            }),
        ),
    ]
}

fn invitation(full: bool) -> mtg::InvitationView {
    mtg::InvitationView {
        message_id: "55".into(),
        account_id: "1".into(),
        method: "request".into(),
        kind: if full { "update" } else { "new" }.into(),
        junk: full,
        summary: "Design Review".into(),
        location: "Room 4".into(),
        start: 1_795_164_600,
        end: 1_795_168_200,
        all_day: full,
        start_date: full.then(|| "2026-11-25".into()),
        end_date: full.then(|| "2026-11-26".into()),
        time_zone: full.then(|| "Europe/Berlin".into()),
        repeats: full,
        occurrence: full,
        organizer: mtg::InvitationOrganizerView {
            name: full.then(|| "Ana Silva".into()),
            address: full.then(|| "ana@example.com".into()),
        },
        sender_address: full.then(|| "ana@example.com".into()),
        sender_matches: full,
        sender_verified: full,
        outdated: !full,
        times_known: full,
        attendee_count: 4,
        you_answer_as: full.then(|| "me@example.com".into()),
        via: full.then(|| "team@example.com".into()),
        addressed_to_you: full,
        your_answer: full.then_some(cal::PartStatName::Accepted),
        event: full.then(|| mtg::InvitationEventView {
            event_id: "9".into(),
            calendar_id: "3".into(),
            calendar_name: "Work".into(),
            revision: Some("\"etag\"".into()),
            cancelled: false,
            read_only: false,
        }),
        changes: full.then(|| mtg::InvitationChangesView {
            summary: "Old title".into(),
            location: "Old room".into(),
            start: 1_795_160_000,
            end: 1_795_163_600,
            all_day: false,
            start_date: Some("2026-11-24".into()),
            end_date: Some("2026-11-25".into()),
            time_changed: true,
        }),
        conflicts: vec![mtg::ConflictView {
            event_id: "7".into(),
            summary: "Lunch".into(),
            start: 1_795_164_600,
            end: 1_795_166_400,
            all_day: full,
            start_date: full.then(|| "2026-11-25".into()),
            end_date: full.then(|| "2026-11-26".into()),
        }],
        reply: full.then(|| mtg::InvitationReplyView {
            name: Some("Bo".into()),
            address: "bo@example.com".into(),
            answer: cal::PartStatName::Declined,
            recorded: true,
            tally: mtg::TallyView {
                accepted: 2,
                tentative: 0,
                declined: 1,
                waiting: 1,
            },
        }),
        calendars: vec![mtg::InvitationCalendarView {
            id: "3".into(),
            name: "Work".into(),
        }],
        reply_by: full.then_some(cal::RepliesByName::Server),
        actions: mtg::InvitationActionsView {
            answer: full,
            update: full,
            remove: full,
            add_only: full,
        },
        reason: full.then(|| "In Junk.".into()),
    }
}

fn meeting_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        let action = to_value(mtg::InvitationActionView {
            outcome: if full { "deleted" } else { "not_added" }.into(),
            reply: if full { "failed" } else { "not_sent" }.into(),
            reply_error: full.then(|| "The mail server refused it.".into()),
            added: full,
            sent: false,
            event_id: full.then(|| "9".into()),
            deleted_id: full.then(|| "4".into()),
            invitation: full.then(|| invitation(true)),
        });
        all.extend([
            (
                "mail_calendar_event_answer",
                200,
                to_value(mtg::EventAnswerView {
                    outcome: "saved".into(),
                    reply: if full { "by_server" } else { "not_sent" }.into(),
                    reply_error: None,
                    sent: full,
                    event_id: full.then(|| "12".into()),
                }),
                full,
            ),
            (
                "mail_message_invitation",
                200,
                to_value(mtg::MessageInvitationView {
                    invitation: full.then(|| invitation(false)),
                }),
                full,
            ),
            (
                "mail_message_invitation",
                200,
                to_value(mtg::MessageInvitationView {
                    invitation: Some(invitation(full)),
                }),
                full,
            ),
            ("mail_message_invitation_answer", 200, action.clone(), full),
            ("mail_message_invitation_update", 200, action.clone(), full),
            ("mail_message_invitation_remove", 200, action.clone(), full),
            ("mail_message_invitation_add", 200, action, full),
        ]);
    }
    all.extend(free_busy_results());
    all
}

/// The Scheduling Assistant's answers: the engine's `FreeBusy` as the
/// desktop sends it, every outcome, state and kind.
fn free_busy_results() -> Vec<(&'static str, u16, Value, bool)> {
    use wemailit_core::calendar::freebusy::{
        BusyKind, BusyPeriod, FreeBusy, FreeBusyOutcome, PersonBusy, PersonState,
    };
    let row = |address: &str, you: bool, state: PersonState, busy: Vec<BusyPeriod>| PersonBusy {
        address: address.into(),
        you,
        state,
        busy,
        truncated: you,
    };
    let mut all = Vec::new();
    for (i, outcome) in [
        FreeBusyOutcome::Answered,
        FreeBusyOutcome::NotOffered,
        FreeBusyOutcome::SignInRefused,
        FreeBusyOutcome::Unavailable,
    ]
    .into_iter()
    .enumerate()
    {
        let full = i == 0;
        let busy = if full {
            vec![
                BusyPeriod {
                    start: 1_700_003_600,
                    end: 1_700_005_400,
                    kind: BusyKind::Busy,
                },
                BusyPeriod {
                    start: 1_700_007_200,
                    end: 1_700_010_800,
                    kind: BusyKind::Tentative,
                },
                BusyPeriod {
                    start: 1_700_014_400,
                    end: 1_700_018_000,
                    kind: BusyKind::Away,
                },
            ]
        } else {
            Vec::new()
        };
        let found = FreeBusy {
            outcome,
            from: 1_700_000_000,
            to: 1_700_086_400,
            people: if full {
                vec![
                    row("ada@example.com", true, PersonState::Known, busy),
                    row("lee@example.com", false, PersonState::NotKnown, Vec::new()),
                    row("out@example.net", false, PersonState::Outside, Vec::new()),
                ]
            } else {
                Vec::new()
            },
        };
        all.push(("mail_calendar_free_busy", 200, to_value(found), full));
    }
    all
}

fn meeting_arguments() -> Vec<(&'static str, Value)> {
    vec![
        (
            "mail_calendar_event_answer",
            to_value(cwr::EventRequestArgs {
                event_id: 12,
                request: mtg::EventAnswerRequest {
                    answer: "tentative".into(),
                    revision: "\"1\"".into(),
                    send_reply: false,
                    answer_as_self: true,
                },
            }),
        ),
        (
            "mail_calendar_free_busy",
            to_value(super::calendar_freebusy::FreeBusyArgs {
                calendar_id: 7,
                request: super::calendar_freebusy::FreeBusyRequest {
                    people: Some(vec!["lee@example.com".into()]),
                    from: Some(1_700_000_000),
                    to: Some(1_700_086_400),
                },
            }),
        ),
        (
            "mail_message_invitation",
            to_value(mtg::InvitationArgs {
                message_id: 55,
                time_zone: Some("Europe/Berlin".into()),
            }),
        ),
        (
            "mail_message_invitation_answer",
            to_value(mtg::MessageRequestArgs {
                message_id: 55,
                request: mtg::InvitationAnswerRequest {
                    answer: "accepted".into(),
                    send_reply: true,
                    comment: "See you".into(),
                    calendar_id: Some(mtg::BodyId::Number(3)),
                    revision: Some("\"etag\"".into()),
                    answer_as_self: true,
                },
            }),
        ),
        (
            "mail_message_invitation_update",
            to_value(mtg::MessageRequestArgs {
                message_id: 55,
                request: mtg::InvitationChangeRequest {
                    revision: "\"etag\"".into(),
                    confirm_unverified: true,
                },
            }),
        ),
        (
            "mail_message_invitation_remove",
            to_value(mtg::MessageRequestArgs {
                message_id: 55,
                request: mtg::InvitationChangeRequest {
                    revision: "\"etag\"".into(),
                    confirm_unverified: true,
                },
            }),
        ),
        (
            "mail_message_invitation_add",
            to_value(mtg::MessageRequestArgs {
                message_id: 55,
                request: mtg::InvitationAddRequest {
                    calendar_id: mtg::BodyId::Number(3),
                },
            }),
        ),
    ]
}

/// Results of each command: (command, status, value, every optional field
/// filled).
#[allow(clippy::too_many_lines)] // One entry per command.
fn results() -> Vec<(&'static str, u16, Value, bool)> {
    let limits = wemailit_core::EngineLimits::default();
    let mut all = Vec::new();
    for full in [true, false] {
        all.extend([
            (
                "mail_accounts",
                200,
                to_value(vec![MailAccountView {
                    id: "1".into(),
                    email: "ada@example.com".into(),
                    display_name: "Ada".into(),
                }]),
                full,
            ),
            ("mail_folders", 200, to_value(vec![folder(full)]), full),
            (
                "mail_conversations",
                200,
                to_value(ConversationPageView {
                    items: summaries(full),
                    total: 1,
                    offset: 0,
                    limit: 50,
                }),
                full,
            ),
            (
                "mail_conversation",
                200,
                to_value(ConversationView {
                    id: "9".into(),
                    account_id: "1".into(),
                    messages: vec![message(full)],
                }),
                full,
            ),
            ("mail_search", 200, to_value(search_page(full)), full),
            ("mail_body", 200, to_value(body(full)), full),
            (
                "mail_load_images",
                200,
                to_value(RemoteImagesView {
                    total: 4,
                    loaded: 2,
                    failed: 2,
                    left_out: u32::from(!full),
                    reasons: if full {
                        vec![
                            PictureFailureView::NotFound,
                            PictureFailureView::NotPicture,
                            PictureFailureView::TooLarge,
                            PictureFailureView::TimedOut,
                            PictureFailureView::Unreachable,
                            PictureFailureView::Limited,
                        ]
                    } else {
                        Vec::new()
                    },
                    asked: full,
                }),
                full,
            ),
            (
                "mail_limits",
                200,
                to_value(MailLimitsView::of(&limits)),
                full,
            ),
            ("mail_set_flags", 200, to_value(action_report(full)), full),
            ("mail_move", 200, to_value(action_report(full)), full),
            ("mail_send", 200, to_value(send_result(full)), full),
            ("mail_sent_copy", 200, to_value(sent_copy(full)), full),
            (
                "mail_sync_settings",
                200,
                to_value(SyncSettingsView::of(
                    wemailit_core::background::SyncChoice::Every15,
                    super::mail::BACKGROUND_SYNC_INTERVAL,
                )),
                full,
            ),
            (
                "mail_set_sync_settings",
                200,
                to_value(SyncSettingsView::of(
                    wemailit_core::background::SyncChoice::Manual,
                    super::mail::BACKGROUND_SYNC_INTERVAL,
                )),
                full,
            ),
            (
                "mail_sync_status",
                200,
                to_value(SyncStatusView {
                    running: !full,
                    next_sync_at: full.then_some(1_700_000_300),
                    last_synced_at: full.then_some(1_700_000_000),
                    interval_minutes: full.then_some(5),
                    change_marker: "1700000000000001".to_owned(),
                    problems: if full {
                        vec![
                            SyncProblemView {
                                account_id: "7".to_owned(),
                                problem: SyncProblemCode::NotSynced,
                                next_try_at: Some(1_700_000_600),
                            },
                            SyncProblemView {
                                account_id: "8".to_owned(),
                                problem: SyncProblemCode::PasswordRefused,
                                next_try_at: None,
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                }),
                full,
            ),
            ("mail_filters", 200, to_value(filters_view(full)), full),
            (
                "mail_save_filters",
                200,
                to_value(filters_save_result(full)),
                full,
            ),
            (
                "mail_apply_filter",
                200,
                to_value(filter_apply_result(full, flt::FilterApplyOutcome::Applied)),
                full,
            ),
        ]);
    }
    // Every status, reason and outcome is one the contract knows.
    for status in [
        flt::FiltersStatus::Ready,
        flt::FiltersStatus::Unavailable,
        flt::FiltersStatus::SignInRefused,
    ] {
        let view = flt::FiltersView::new(wemailit_core::AccountId(2), String::new(), status);
        all.push(("mail_filters", 200, to_value(view), false));
    }
    for reason in [
        flt::ElsewhereReason::TooLarge,
        flt::ElsewhereReason::NotUtf8,
        flt::ElsewhereReason::NotWemailit,
        flt::ElsewhereReason::OlderFormat,
        flt::ElsewhereReason::NewerFormat,
        flt::ElsewhereReason::Changed,
    ] {
        let mut view = filters_view(true);
        if let Some(made) = view.made_elsewhere.as_mut() {
            made.reason = reason;
        }
        all.push(("mail_filters", 200, to_value(view), true));
    }
    for outcome in [
        flt::FiltersSaveOutcome::Saved,
        flt::FiltersSaveOutcome::ChangedElsewhere,
        flt::FiltersSaveOutcome::ReadOnly,
        flt::FiltersSaveOutcome::MissingExtensions,
        flt::FiltersSaveOutcome::NotAccepted,
        flt::FiltersSaveOutcome::NoSpace,
        flt::FiltersSaveOutcome::NameTaken,
        flt::FiltersSaveOutcome::Unavailable,
        flt::FiltersSaveOutcome::SignInRefused,
    ] {
        let result = flt::FiltersSaveResult::outcome(outcome);
        all.push(("mail_save_filters", 200, to_value(result), false));
    }
    for outcome in [
        flt::FilterApplyOutcome::Counted,
        flt::FilterApplyOutcome::Applied,
        flt::FilterApplyOutcome::CannotCheck,
        flt::FilterApplyOutcome::NothingToApply,
        flt::FilterApplyOutcome::FolderMissing,
    ] {
        let result = filter_apply_result(false, outcome);
        all.push(("mail_apply_filter", 200, to_value(result), false));
    }
    for full in [true, false] {
        all.push(("mail_vacation", 200, to_value(vacation_view(full)), full));
        let result = vac::VacationSaveResult {
            vacation: Some(vacation_view(full)),
            warnings: full,
            missing_extensions: if full {
                vec!["date".into()]
            } else {
                Vec::new()
            },
            over_quota: full,
            script_name: full.then(|| "wemailit".to_owned()),
            ..vac::VacationSaveResult::outcome(vac::VacationSaveOutcomeView::Saved)
        };
        all.push(("mail_save_vacation", 200, to_value(result), full));
    }
    for outcome in [
        vac::VacationSaveOutcomeView::Saved,
        vac::VacationSaveOutcomeView::ChangedElsewhere,
        vac::VacationSaveOutcomeView::ReadOnly,
        vac::VacationSaveOutcomeView::MissingExtensions,
        vac::VacationSaveOutcomeView::NotAccepted,
        vac::VacationSaveOutcomeView::NoSpace,
        vac::VacationSaveOutcomeView::NameTaken,
        vac::VacationSaveOutcomeView::Unavailable,
        vac::VacationSaveOutcomeView::SignInRefused,
    ] {
        let result = vac::VacationSaveResult::outcome(outcome);
        all.push(("mail_save_vacation", 200, to_value(result), false));
    }
    for status in [
        flt::FiltersStatus::Ready,
        flt::FiltersStatus::Unavailable,
        flt::FiltersStatus::SignInRefused,
    ] {
        let mut view = vacation_view(false);
        view.status = status;
        all.push(("mail_vacation", 200, to_value(view), false));
    }
    all.push((
        "mail_sync_account",
        200,
        to_value(SyncResultView {
            status: SyncStatus::Completed,
            new_messages: 3,
            failed_folders: 0,
            partial: false,
        }),
        true,
    ));
    // A sync still running is the server's 202.
    all.push((
        "mail_sync_account",
        202,
        to_value(SyncResultView::running()),
        true,
    ));
    all.extend(contacts_results());
    all.extend(contacts_write_results());
    all.extend(calendar_results());
    all.extend(calendar_write_results());
    all.extend(subscribe_results());
    all.extend(meeting_results());
    all.extend(drafts_results());
    all.extend(pictures_results());
    all.extend(tags_results());
    all.extend(signatures_results());
    all.extend(later_results());
    all
}

/// The signature and template commands' results, with every field filled
/// and with the lists empty.
#[allow(clippy::too_many_lines)] // One entry per command.
fn signatures_results() -> Vec<(&'static str, u16, Value, bool)> {
    use super::signatures as sg;
    let mut all = Vec::new();
    for full in [true, false] {
        let removed = full.then_some(1_700_000_000);
        let signature = sg::SignatureView {
            id: "7".into(),
            name: "Work Full".into(),
            format: if full {
                sg::SignatureFormatView::Rich
            } else {
                sg::SignatureFormatView::Plain
            },
            body: "<p>Dana</p>".into(),
            picture_count: usize::from(full),
            picture_bytes: if full { 1200 } else { 0 },
            updated_at: 1_700_000_000,
            removed_at: removed,
            restore_until: removed.map(|at| at + 2_592_000),
        };
        let full_signature = sg::SignatureFullView {
            summary: signature.clone(),
            pictures: if full {
                vec![sg::SignaturePictureView {
                    content_id: "0123456789abcdef0123456789abcdef@wemailit".into(),
                    content_type: "image/png".into(),
                    filename: "logo.png".into(),
                    size: 1200,
                    content_base64: "iVBORw==".into(),
                }]
            } else {
                Vec::new()
            },
        };
        let cleaned = sg::CleanedView {
            remote_pictures: usize::from(full),
            other: full,
        };
        let list = sg::SignatureListView {
            signatures: if full {
                vec![signature.clone()]
            } else {
                Vec::new()
            },
            defaults: if full {
                vec![sg::SignatureDefaultsView {
                    account_id: "1".into(),
                    new_messages: Some("7".into()),
                    replies: Some("7".into()),
                }]
            } else {
                Vec::new()
            },
            dash_line: full,
            max_signatures: 50,
            max_name_length: 60,
            max_characters: 10_000,
            max_pictures: 3,
            max_picture_bytes: 524_288,
        };
        let template = sg::TemplateView {
            id: "9".into(),
            name: "Invoice Reminder".into(),
            account_id: full.then(|| "1".into()),
            subject: "Invoice".into(),
            html: "<p>Hi [First Name],</p>".into(),
            files: if full {
                vec![sg::TemplateFileView {
                    id: "3".into(),
                    filename: "terms.pdf".into(),
                    content_type: "application/pdf".into(),
                    size: 2048,
                    content_id: Some("0123456789abcdef0123456789abcdef@wemailit".into()),
                }]
            } else {
                Vec::new()
            },
            updated_at: 1_700_000_000,
            removed_at: removed,
            restore_until: removed.map(|at| at + 2_592_000),
        };
        let templates = sg::TemplateListView {
            templates: if full {
                vec![template.clone()]
            } else {
                Vec::new()
            },
            file_bytes: if full { 2048 } else { 0 },
            max_templates: 200,
            max_name_length: 80,
            max_characters: 50_000,
            max_files: 5,
            max_bytes: 10_485_760,
            max_storage_bytes: 104_857_600,
        };
        let saved = sg::SignatureSavedView {
            signature: full_signature.clone(),
            cleaned,
        };
        let change = sg::SignatureChangeView {
            signature: signature.clone(),
        };
        let template_saved = sg::TemplateSavedView {
            template: template.clone(),
            cleaned,
        };
        let template_change = sg::TemplateChangeView {
            template: template.clone(),
        };
        all.extend([
            ("mail_signatures", 200, to_value(list.clone()), full),
            ("mail_signature", 200, to_value(full_signature), full),
            ("mail_signature_create", 200, to_value(saved.clone()), full),
            ("mail_signature_save", 200, to_value(saved), full),
            ("mail_signature_remove", 200, to_value(change.clone()), full),
            ("mail_signature_restore", 200, to_value(change), full),
            ("mail_signature_defaults", 200, to_value(list), full),
            (
                "mail_signature_settings",
                200,
                to_value(sg::SignatureSettingsView { dash_line: full }),
                full,
            ),
            ("mail_templates", 200, to_value(templates), full),
            ("mail_template", 200, to_value(template), full),
            (
                "mail_template_file",
                200,
                to_value(sg::TemplateFileContentView {
                    filename: "terms.pdf".into(),
                    content_type: "application/pdf".into(),
                    content_id: full.then(|| "0123456789abcdef0123456789abcdef@wemailit".into()),
                    content_base64: "JVBERg==".into(),
                }),
                full,
            ),
            (
                "mail_template_create",
                200,
                to_value(template_saved.clone()),
                full,
            ),
            ("mail_template_save", 200, to_value(template_saved), full),
            (
                "mail_template_remove",
                200,
                to_value(template_change.clone()),
                full,
            ),
            (
                "mail_template_restore",
                200,
                to_value(template_change),
                full,
            ),
        ]);
    }
    all
}

/// The tag commands' results, with every field filled and with the lists
/// empty.
#[allow(clippy::too_many_lines)] // One entry per command.
fn tags_results() -> Vec<(&'static str, u16, Value, bool)> {
    use super::tags as tg;
    let mut all = Vec::new();
    for full in [true, false] {
        let list = tg::TagListView {
            tags: if full {
                vec![tg::TagView {
                    id: "4".into(),
                    name: "Project Harbor".into(),
                    color: tg::TagColorView::Blue,
                    keyword: "project_harbor".into(),
                    conversation_count: 2,
                    message_count: 3,
                }]
            } else {
                Vec::new()
            },
            recently_removed: if full {
                vec![tg::RemovedTagView {
                    id: "5".into(),
                    name: "Old".into(),
                    color: tg::TagColorView::Grey,
                    keyword: "old".into(),
                    removed_at: 1_700_000_000,
                    restore_until: 1_702_592_000,
                }]
            } else {
                Vec::new()
            },
            found: if full {
                vec![tg::FoundKeywordView {
                    keyword: "Project_Board".into(),
                    name: "Project Board".into(),
                    conversation_count: 1,
                    message_count: 1,
                }]
            } else {
                Vec::new()
            },
            max_tags: 20,
            max_name_length: 40,
        };
        let change = |tag: bool| tg::TagListChangeView {
            tag_id: tag.then(|| "4".into()),
            added: u32::from(!tag) * 5,
            list: list.clone(),
        };
        all.extend([
            ("mail_tags", 200, to_value(list.clone()), full),
            ("mail_tag_create", 200, to_value(change(full)), full),
            ("mail_tag_change", 200, to_value(change(full)), full),
            ("mail_tag_remove", 200, to_value(change(full)), full),
            ("mail_tag_restore", 200, to_value(change(full)), full),
            ("mail_tag_adopt", 200, to_value(change(full)), full),
            ("mail_tags_common", 200, to_value(change(full)), full),
            ("mail_tag_mail", 200, to_value(action_report(full)), full),
            (
                "mail_folder_tag_rules",
                200,
                to_value(tg::FolderTagRulesView {
                    known: full,
                    read_only: full,
                    any_new: !full,
                    not_accepted_tag_ids: if full { vec!["4".into()] } else { Vec::new() },
                }),
                full,
            ),
            (
                "mail_tag_conversations",
                200,
                to_value(search_page(full)),
                full,
            ),
            (
                "mail_tag_places",
                200,
                to_value(tg::TagPlacesView {
                    folders: if full {
                        vec![tg::TagFolderView {
                            folder_id: "3".into(),
                            account_id: "1".into(),
                            message_ids: vec!["11".into()],
                        }]
                    } else {
                        Vec::new()
                    },
                    conversation_count: u32::from(full),
                    message_count: u32::from(full),
                    more: false,
                }),
                full,
            ),
        ]);
        all.extend([
            (
                "mail_search_server",
                200,
                to_value(server_search(full)),
                full,
            ),
            (
                "mail_search_server_open",
                200,
                to_value(sr::OpenedServerHitView {
                    message_id: "11".into(),
                    conversation_id: "9".into(),
                }),
                full,
            ),
            (
                "mail_saved_searches",
                200,
                to_value(sr::SavedSearchListView {
                    items: vec![saved_search(false)],
                    removed: if full {
                        vec![saved_search(true)]
                    } else {
                        Vec::new()
                    },
                    max: 20,
                }),
                full,
            ),
            (
                "mail_saved_search_create",
                200,
                to_value(saved_search(full)),
                full,
            ),
            (
                "mail_saved_search_change",
                200,
                to_value(saved_search(full)),
                full,
            ),
            (
                "mail_saved_search_remove",
                200,
                to_value(saved_search(full)),
                full,
            ),
            (
                "mail_saved_search_restore",
                200,
                to_value(saved_search(full)),
                full,
            ),
        ]);
    }
    for color in [
        tg::TagColorView::Cyan,
        tg::TagColorView::Green,
        tg::TagColorView::Amber,
        tg::TagColorView::Pink,
    ] {
        all.push((
            "mail_tags",
            200,
            to_value(tg::TagListView {
                tags: vec![tg::TagView {
                    id: "4".into(),
                    name: "A".into(),
                    color,
                    keyword: "a".into(),
                    conversation_count: 0,
                    message_count: 0,
                }],
                recently_removed: Vec::new(),
                found: Vec::new(),
                max_tags: 20,
                max_name_length: 40,
            }),
            true,
        ));
    }
    all
}

/// The pictures commands' results; every kind and state once.
fn pictures_results() -> Vec<(&'static str, u16, Value, bool)> {
    use super::pictures as pic;
    let picture = |kind: &'static str, state: &'static str, full: bool| pic::PictureView {
        index: 2,
        filename: "logo.png".into(),
        kind,
        label: "PNG",
        size: 10,
        width: full.then_some(4),
        height: full.then_some(3),
        description: full.then(|| "Club logo".into()),
        state,
    };
    let mut all = Vec::new();
    for full in [true, false] {
        let list = pic::PictureListView {
            message_id: "11".into(),
            pictures: vec![picture("png", "shown", full)],
            in_junk: !full,
            sender: pic::SenderTrustView {
                address: full.then(|| "news@harbor.example".into()),
                verified: full,
                can_always_load: false,
                always_load: full,
                trusted_id: full.then(|| "7".into()),
            },
        };
        let sender = pic::TrustedSenderView {
            id: "7".into(),
            account_id: "1".into(),
            address: "news@harbor.example".into(),
            added_at: 1_700_000_000,
        };
        all.extend([
            ("mail_pictures", 200, to_value(list), full),
            ("mail_trust_sender", 200, to_value(sender.clone()), full),
            (
                "mail_trusted_senders",
                200,
                to_value(pic::TrustedSendersView {
                    senders: if full { vec![sender] } else { Vec::new() },
                }),
                full,
            ),
        ]);
    }
    let kinds = ["png", "jpeg", "gif", "webp", "svg", "other"];
    let states = [
        "shown",
        "large",
        "too_large",
        "too_big",
        "not_picture",
        "unreadable",
    ];
    for (kind, state) in kinds.into_iter().zip(states) {
        all.push((
            "mail_pictures",
            200,
            to_value(pic::PictureListView {
                message_id: "11".into(),
                pictures: vec![picture(kind, state, false)],
                in_junk: false,
                sender: pic::SenderTrustView {
                    address: None,
                    verified: false,
                    can_always_load: false,
                    always_load: false,
                    trusted_id: None,
                },
            }),
            false,
        ));
    }
    all
}

/// Arguments of each command with every field given.
#[allow(clippy::too_many_lines)] // One entry per command.
fn full_arguments() -> Vec<(&'static str, Value)> {
    let mut all = vec![
        ("mail_accounts", to_value(NoArgs {})),
        ("mail_folders", to_value(AccountArgs { account_id: 1 })),
        (
            "mail_conversations",
            to_value(ConversationsArgs {
                folder_id: 3,
                offset: Some(0),
                limit: Some(50),
            }),
        ),
        (
            "mail_conversation",
            to_value(ConversationArgs { conversation_id: 9 }),
        ),
        (
            "mail_search",
            to_value(SearchArgs {
                request: SearchRequest {
                    q: Some("invoice".into()),
                    account_id: Some(1),
                    folder_id: Some(3),
                    include_junk_and_trash: Some(true),
                    from: Some("ada".into()),
                    sent_to: Some("bob".into()),
                    subject: Some("plan".into()),
                    after: Some(1_700_000_000),
                    before: Some(1_700_100_000),
                    has_attachment: Some(true),
                    unread: Some(true),
                    flagged: Some(true),
                    keywords: Some(vec!["finance".into()]),
                    folder_ids: Some(vec![3]),
                    sort: Some(SearchSortWire::Oldest),
                    offset: Some(0),
                    limit: Some(20),
                },
            }),
        ),
        ("mail_body", to_value(MessageArgs { message_id: 11 })),
        ("mail_load_images", to_value(MessageArgs { message_id: 11 })),
        ("mail_limits", to_value(NoArgs {})),
        ("mail_sync_account", to_value(AccountArgs { account_id: 1 })),
        (
            "mail_set_flags",
            to_value(FlagsArgs {
                folder_id: 3,
                request: FlagsRequest {
                    message_ids: vec![11],
                    conversation_ids: vec![9],
                    seen: Some(true),
                    flagged: Some(false),
                },
            }),
        ),
        (
            "mail_move",
            to_value(MoveArgs {
                folder_id: 3,
                request: MoveRequest {
                    message_ids: vec![11],
                    conversation_ids: vec![9],
                    target: Some(MoveRole::Archive),
                    target_folder_id: Some(5),
                },
            }),
        ),
        (
            "mail_send",
            to_value(SendArgs {
                account_id: 1,
                request: SendMessageRequest {
                    idempotency_key: "k-1".into(),
                    from: Some(AddressInput {
                        name: Some("Ada".into()),
                        address: "ada@example.com".into(),
                    }),
                    to: vec![AddressInput {
                        name: None,
                        address: "bob@example.com".into(),
                    }],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: "Hello".into(),
                    text: "Hi".into(),
                    html: Some("<p>Hi</p>".into()),
                    attachments: vec![AttachmentInput {
                        filename: "a.txt".into(),
                        content_type: "text/plain".into(),
                        content_base64: "aGk=".into(),
                    }],
                    link: Some(LinkInput {
                        kind: DraftLinkKind::Forward,
                        message_id: 11,
                    }),
                    forward_attachments: vec![0, 2],
                    pictures: vec![crate::commands::wire::PictureInput {
                        content_id: "0123456789abcdef0123456789abcdef@wemailit".into(),
                        filename: "beach.png".into(),
                        content_base64: "aGk=".into(),
                        keep_details: true,
                    }],
                    draft: Some(SentDraftInput {
                        message_id: 15,
                        draft_id: Some("0123456789abcdef0123456789abcdef".into()),
                        kept_attachments: vec![1],
                        kept_pictures: vec![crate::commands::wire::KeptPictureInput {
                            index: 2,
                            keep_details: false,
                        }],
                    }),
                },
            }),
        ),
        (
            "mail_sent_copy",
            to_value(SentCopyArgs {
                account_id: 1,
                idempotency_key: "k-1".into(),
            }),
        ),
        ("mail_sync_settings", to_value(NoArgs {})),
        (
            "mail_set_sync_settings",
            to_value(SyncSettingsArgs {
                request: SyncSettingsRequest {
                    choice: SyncChoiceName::Every30,
                },
            }),
        ),
        ("mail_sync_status", to_value(NoArgs {})),
        ("mail_filters", to_value(AccountArgs { account_id: 1 })),
        (
            "mail_save_filters",
            to_value(flt::SaveFiltersArgs {
                account_id: 1,
                request: flt::FiltersSaveRequest {
                    version: "none".into(),
                    rules: vec![filter_rule()],
                },
            }),
        ),
        (
            "mail_apply_filter",
            to_value(flt::ApplyFilterArgs {
                account_id: 1,
                request: flt::FilterApplyRequest {
                    mode: flt::FilterApplyMode::Apply,
                    rule: filter_rule(),
                },
            }),
        ),
        ("mail_vacation", to_value(AccountArgs { account_id: 1 })),
        (
            "mail_save_vacation",
            to_value(vac::SaveVacationArgs {
                account_id: 1,
                request: vac::VacationSaveRequest {
                    version: "none".into(),
                    time_zone: Some("Europe/Berlin".into()),
                    vacation: vac::VacationInputView {
                        enabled: true,
                        start_date: Some("2026-12-21".into()),
                        end_date: Some("2027-01-03".into()),
                        subject: "Away".into(),
                        message: "I am away.".into(),
                        days: 7,
                        addresses: vec!["ada@example.org".into()],
                    },
                },
            }),
        ),
    ];
    all.extend(contacts_arguments());
    all.extend(contacts_write_arguments());
    all.extend(calendar_arguments());
    all.extend(calendar_write_arguments());
    all.extend(subscribe_arguments());
    all.extend(meeting_arguments());
    all.extend(drafts_arguments());
    all.extend([
        ("mail_pictures", to_value(MessageArgs { message_id: 11 })),
        (
            "mail_trust_sender",
            to_value(MessageArgs { message_id: 11 }),
        ),
        ("mail_trusted_senders", to_value(NoArgs {})),
        (
            "mail_remove_trusted_sender",
            to_value(super::pictures::SenderArgs { sender_id: 7 }),
        ),
    ]);
    all.extend(tags_arguments());
    all.extend(signatures_arguments());
    all.extend(later_arguments());
    all
}

/// The tag commands' arguments with every field given.
#[allow(clippy::too_many_lines)]
fn tags_arguments() -> Vec<(&'static str, Value)> {
    use super::tags as tg;
    vec![
        ("mail_tags", to_value(NoArgs {})),
        (
            "mail_tag_create",
            to_value(tg::TagCreateArgs {
                request: tg::NewTagRequest {
                    name: "Finance".into(),
                    color: Some(tg::TagColorView::Blue),
                },
            }),
        ),
        (
            "mail_tag_change",
            to_value(tg::TagChangeArgs {
                tag_id: 4,
                request: tg::ChangeTagRequest {
                    name: Some("Money".into()),
                    color: Some(tg::TagColorView::Green),
                },
            }),
        ),
        ("mail_tag_remove", to_value(tg::TagArgs { tag_id: 4 })),
        ("mail_tag_restore", to_value(tg::TagArgs { tag_id: 4 })),
        (
            "mail_tag_adopt",
            to_value(tg::TagAdoptArgs {
                request: tg::AdoptTagRequest {
                    keyword: "Project_Board".into(),
                    color: Some(tg::TagColorView::Amber),
                },
            }),
        ),
        ("mail_tags_common", to_value(NoArgs {})),
        (
            "mail_tag_mail",
            to_value(tg::TagMailArgs {
                folder_id: 3,
                request: tg::TagMailRequest {
                    message_ids: vec![11],
                    conversation_ids: vec![21],
                    tag_id: 4,
                    add: true,
                },
            }),
        ),
        (
            "mail_folder_tag_rules",
            to_value(tg::FolderRulesArgs { folder_id: 3 }),
        ),
        (
            "mail_tag_conversations",
            to_value(tg::TagConversationsArgs {
                tag_id: 4,
                offset: Some(0),
                limit: Some(50),
            }),
        ),
        ("mail_tag_places", to_value(tg::TagArgs { tag_id: 4 })),
        (
            "mail_search_server",
            to_value(ServerSearchArgs {
                request: ServerSearchRequest {
                    account_id: Some(1),
                    folder_id: Some(3),
                    include_junk_and_trash: Some(false),
                    q: Some("invoice".into()),
                    from: Some("ada".into()),
                    sent_to: Some("bob".into()),
                    subject: Some("plan".into()),
                    since: Some("2026-01-01".into()),
                    before: Some("2026-02-01".into()),
                    unread: Some(true),
                    flagged: Some(false),
                    limit: Some(50),
                },
            }),
        ),
        (
            "mail_search_server_open",
            to_value(sr::OpenServerHitArgs {
                request: sr::OpenServerHitRequest {
                    folder_id: 3,
                    uidvalidity: 1000,
                    uid: 7,
                },
            }),
        ),
        ("mail_saved_searches", to_value(NoArgs {})),
        (
            "mail_saved_search_create",
            to_value(sr::CreateArgs {
                request: sr::NewSavedSearchRequest {
                    name: "Invoices".into(),
                    query: saved_search(true).query,
                },
            }),
        ),
        (
            "mail_saved_search_change",
            to_value(sr::ChangeArgs {
                saved_search_id: 7,
                request: sr::ChangeSavedSearchRequest {
                    name: Some("Bills".into()),
                    query: Some(saved_search(true).query),
                },
            }),
        ),
        (
            "mail_saved_search_remove",
            to_value(sr::SavedSearchArgs { saved_search_id: 7 }),
        ),
        (
            "mail_saved_search_restore",
            to_value(sr::SavedSearchArgs { saved_search_id: 7 }),
        ),
    ]
}

/// The signature and template commands' arguments with every field given.
#[allow(clippy::too_many_lines)] // One entry per command.
fn signatures_arguments() -> Vec<(&'static str, Value)> {
    use super::signatures as sg;
    let request = || sg::SignatureRequest {
        name: "Work Full".into(),
        format: sg::SignatureFormatView::Rich,
        body: "<p>Dana</p>".into(),
        pictures: vec![sg::PictureInputView {
            content_id: "0123456789abcdef0123456789abcdef@wemailit".into(),
            filename: "logo.png".into(),
            content_base64: "iVBORw==".into(),
        }],
    };
    let template = || sg::TemplateRequest {
        name: "Invoice Reminder".into(),
        account_id: Some("1".into()),
        subject: "Invoice".into(),
        html: "<p>Hi [First Name],</p>".into(),
        kept_files: vec!["3".into()],
        files: vec![sg::TemplateFileInputView {
            filename: "terms.pdf".into(),
            content_type: "application/pdf".into(),
            content_id: Some("0123456789abcdef0123456789abcdef@wemailit".into()),
            content_base64: "JVBERg==".into(),
        }],
    };
    vec![
        ("mail_signatures", to_value(NoArgs {})),
        (
            "mail_signature",
            to_value(sg::SignatureArgs { signature_id: 7 }),
        ),
        (
            "mail_signature_create",
            to_value(sg::SignatureCreateArgs { request: request() }),
        ),
        (
            "mail_signature_save",
            to_value(sg::SignatureSaveArgs {
                signature_id: 7,
                request: request(),
            }),
        ),
        (
            "mail_signature_remove",
            to_value(sg::SignatureArgs { signature_id: 7 }),
        ),
        (
            "mail_signature_restore",
            to_value(sg::SignatureArgs { signature_id: 7 }),
        ),
        (
            "mail_signature_defaults",
            to_value(sg::SignatureDefaultsArgs {
                request: sg::SignatureDefaultsRequest {
                    account_id: "1".into(),
                    new_messages: Some("7".into()),
                    replies: Some("7".into()),
                },
            }),
        ),
        (
            "mail_signature_settings",
            to_value(sg::SignatureSettingsArgs {
                request: sg::SignatureSettingsRequest { dash_line: true },
            }),
        ),
        ("mail_templates", to_value(NoArgs {})),
        (
            "mail_template",
            to_value(sg::TemplateArgs { template_id: 9 }),
        ),
        (
            "mail_template_file",
            to_value(sg::TemplateFileArgs {
                template_id: 9,
                file_id: 3,
            }),
        ),
        (
            "mail_template_create",
            to_value(sg::TemplateCreateArgs {
                request: template(),
            }),
        ),
        (
            "mail_template_save",
            to_value(sg::TemplateSaveArgs {
                template_id: 9,
                request: template(),
            }),
        ),
        (
            "mail_template_remove",
            to_value(sg::TemplateArgs { template_id: 9 }),
        ),
        (
            "mail_template_restore",
            to_value(sg::TemplateArgs { template_id: 9 }),
        ),
    ]
}

fn attachment(full: bool) -> MailAttachmentView {
    MailAttachmentView {
        index: 0,
        // As the real views give it: a Content-ID only on an inline picture.
        content_id: full.then(|| "0123456789abcdef0123456789abcdef@wemailit".into()),
        filename: full.then(|| "plan.png".into()),
        content_type: if full { "image/png" } else { "application/pdf" }.into(),
        size: 10,
        inline: full,
        forwardable: true,
    }
}

#[allow(clippy::too_many_lines)] // One entry per command.
fn drafts_results() -> Vec<(&'static str, u16, Value, bool)> {
    let mut all = Vec::new();
    for full in [true, false] {
        let place = to_value(DraftsFolderView {
            account_id: "1".into(),
            folder: full.then(|| folder(true)),
            chosen: full,
        });
        all.extend([
            ("mail_drafts_folder", 200, place.clone(), full),
            ("mail_set_drafts_folder", 200, place, full),
            (
                "mail_save_draft",
                200,
                to_value(DraftSavedView {
                    draft_id: "0123456789abcdef0123456789abcdef".into(),
                    revision: 2,
                    folder_id: "4".into(),
                    message_id: "15".into(),
                    saved_at: 1_700_000_000,
                    note: full.then_some(DraftNoteView::NewerCopyElsewhere),
                    other_copy_id: full.then(|| "14".into()),
                    old_copy: if full {
                        OldCopyView::Removed
                    } else {
                        OldCopyView::None
                    },
                    attachments: vec![attachment(full)],
                }),
                full,
            ),
            (
                "mail_open_draft",
                200,
                to_value(OpenedDraftView {
                    message_id: "15".into(),
                    account_id: "1".into(),
                    draft_id: full.then(|| "0123456789abcdef0123456789abcdef".into()),
                    revision: full.then_some(2),
                    to: vec![address(Some("Bea"))],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    subject: "Plans".into(),
                    text: "Hi".into(),
                    html: full.then(|| "<p>Hi</p>".into()),
                    attachments: vec![attachment(full)],
                    link: full.then_some(OpenedLinkView {
                        kind: OpenedLinkKindView::Forward,
                        message_id: Some("11".into()),
                    }),
                    editable: full,
                    saved_at: full.then_some(1_700_000_000),
                }),
                full,
            ),
            (
                "mail_choose_draft_copy",
                200,
                to_value(DraftChosenView {
                    outcome: if full {
                        ChoiceOutcomeView::Done
                    } else {
                        ChoiceOutcomeView::ChangedAgain
                    },
                    kept_id: full.then(|| "15".into()),
                    drafts_folder_id: "4".into(),
                    trash_folder_id: full.then(|| "6".into()),
                    trashed: if full {
                        vec![TrashedCopyView {
                            message_id: "14".into(),
                            trash_message_id: Some("30".into()),
                        }]
                    } else {
                        Vec::new()
                    },
                    other_copy_id: (!full).then(|| "17".into()),
                }),
                full,
            ),
            (
                "mail_save_draft_to_sent",
                200,
                to_value(SavedToSentView {
                    sent_folder_id: "5".into(),
                    sent_message_id: full.then(|| "31".into()),
                    already_saved: !full,
                    draft: if full {
                        DraftRemovalView::Removed
                    } else {
                        DraftRemovalView::Removing
                    },
                    replayed: !full,
                }),
                full,
            ),
        ]);
    }
    all.push((
        "mail_choose_draft_copy",
        200,
        to_value(DraftChosenView {
            outcome: ChoiceOutcomeView::Done,
            kept_id: Some("14".into()),
            drafts_folder_id: "4".into(),
            trash_folder_id: Some("6".into()),
            trashed: vec![TrashedCopyView {
                message_id: "15".into(),
                trash_message_id: None,
            }],
            other_copy_id: None,
        }),
        false,
    ));
    all.push((
        "mail_save_draft_to_sent",
        200,
        to_value(SavedToSentView {
            sent_folder_id: "5".into(),
            sent_message_id: None,
            already_saved: false,
            draft: DraftRemovalView::NotRemoved,
            replayed: false,
        }),
        false,
    ));
    // Every note, old-copy outcome and link kind is one the contract knows.
    for (note, old) in [
        (DraftNoteView::RemovedElsewhere, OldCopyView::Replaced),
        (DraftNoteView::NewerCopyElsewhere, OldCopyView::MovedToTrash),
        (DraftNoteView::NewerCopyElsewhere, OldCopyView::Kept),
        (DraftNoteView::NewerCopyElsewhere, OldCopyView::Pending),
    ] {
        all.push((
            "mail_save_draft",
            200,
            to_value(DraftSavedView {
                draft_id: "0123456789abcdef0123456789abcdef".into(),
                revision: 1,
                folder_id: "4".into(),
                message_id: "16".into(),
                saved_at: 1,
                note: Some(note),
                other_copy_id: None,
                old_copy: old,
                attachments: Vec::new(),
            }),
            false,
        ));
    }
    let mut reply = all
        .iter()
        .find(|(c, _, _, full)| *c == "mail_open_draft" && *full)
        .map_or_else(Value::default, |(_, _, v, _)| v.clone());
    reply["link"]["kind"] = to_value(OpenedLinkKindView::Reply);
    all.push(("mail_open_draft", 200, reply, true));
    all
}

fn drafts_arguments() -> Vec<(&'static str, Value)> {
    vec![
        (
            "mail_drafts_folder",
            to_value(AccountArgs { account_id: 1 }),
        ),
        (
            "mail_set_drafts_folder",
            to_value(SetDraftsFolderArgs {
                account_id: 1,
                request: DraftsFolderRequest {
                    action: DraftsFolderAction::Choose,
                    folder_id: Some(4),
                },
            }),
        ),
        (
            "mail_save_draft",
            to_value(SaveDraftArgs {
                account_id: 1,
                request: SaveDraftRequest {
                    draft_id: Some("0123456789abcdef0123456789abcdef".into()),
                    saved_copy_id: Some(15),
                    manual: true,
                    kept_attachments: vec![0],
                    kept_pictures: vec![crate::commands::wire::KeptPictureInput {
                        index: 1,
                        keep_details: false,
                    }],
                    pictures: vec![crate::commands::wire::PictureInput {
                        content_id: "0123456789abcdef0123456789abcdef@wemailit".into(),
                        filename: "beach.png".into(),
                        content_base64: "aGk=".into(),
                        keep_details: false,
                    }],
                    from: Some(AddressInput {
                        name: Some("Ada".into()),
                        address: "ada@example.com".into(),
                    }),
                    to: vec![AddressInput {
                        name: None,
                        address: "bob@example.com".into(),
                    }],
                    cc: Vec::new(),
                    bcc: vec![AddressInput {
                        name: None,
                        address: "hidden@example.com".into(),
                    }],
                    subject: "Plans".into(),
                    text: "Hi".into(),
                    html: Some("<p>Hi</p>".into()),
                    attachments: vec![AttachmentInput {
                        filename: "a.txt".into(),
                        content_type: "text/plain".into(),
                        content_base64: "aGk=".into(),
                    }],
                    link: Some(LinkInput {
                        kind: DraftLinkKind::Reply,
                        message_id: 11,
                    }),
                    forward_attachments: vec![2],
                },
            }),
        ),
        ("mail_open_draft", to_value(MessageArgs { message_id: 15 })),
        (
            "mail_choose_draft_copy",
            to_value(ChooseDraftCopyArgs {
                message_id: 15,
                request: ChooseDraftCopyRequest {
                    draft_id: "0123456789abcdef0123456789abcdef".into(),
                    other_copy_id: 14,
                    keep: DraftKeepView::Mine,
                },
            }),
        ),
        // `keep: "other"` is in the smallest arguments (one entry per command here).
        (
            "mail_save_draft_to_sent",
            to_value(SaveToSentArgs {
                message_id: 15,
                request: SaveToSentRequest {
                    idempotency_key: "sts-1".into(),
                },
            }),
        ),
    ]
}

/// The Send Later and Snooze results, with every field filled and with the
/// lists empty.
#[allow(clippy::too_many_lines)] // One entry per command.
fn later_results() -> Vec<(&'static str, u16, Value, bool)> {
    use super::later as lt;
    let mut all = Vec::new();
    for full in [true, false] {
        let item = lt::ScheduledView {
            id: "3".into(),
            account_id: "1".into(),
            message_id: "15".into(),
            message_stored: full,
            draft_id: "0123456789abcdef0123456789abcdef".into(),
            send_at: 1_800_000_000,
            time_zone: "Europe/Berlin".into(),
            state: if full {
                lt::ScheduleStateView::NotSent
            } else {
                lt::ScheduleStateView::Waiting
            },
            problem: full.then_some(lt::ScheduleProblemView::SomeRefused),
            attempts: 1,
            next_try_at: 1_800_000_000,
            sent_at: full.then_some(1_800_000_010),
            refused: if full {
                vec!["old@example.com".into()]
            } else {
                Vec::new()
            },
            subject: "Plans".into(),
            to: if full {
                vec![address(Some("Bea"))]
            } else {
                Vec::new()
            },
        };
        let snoozed = lt::SnoozedView {
            id: "4".into(),
            account_id: "1".into(),
            wake_at: 1_800_000_000,
            time_zone: "UTC".into(),
            state: if full {
                lt::SnoozeStateView::Woken
            } else {
                lt::SnoozeStateView::Snoozed
            },
            origin_name: "INBOX".into(),
            woke_because: full.then_some(lt::WakeReasonView::NewReply),
            woke_at: full.then_some(1_800_000_000),
            back_in_folder_id: full.then(|| "2".into()),
            message_ids: if full { vec!["16".into()] } else { Vec::new() },
            conversation_id: full.then(|| "8".into()),
            subject: "Lunch".into(),
            from: full.then(|| address(Some("Carol"))),
            count: 1,
            folder_missing: full,
        };
        let place = lt::SnoozedFolderView {
            folder_id: full.then(|| "9".into()),
            suggested_folder_id: full.then(|| "9".into()),
        };
        let saved = DraftSavedView {
            draft_id: "0123456789abcdef0123456789abcdef".into(),
            revision: 2,
            folder_id: "4".into(),
            message_id: "15".into(),
            saved_at: 1_700_000_000,
            note: full.then_some(DraftNoteView::NewerCopyElsewhere),
            other_copy_id: full.then(|| "14".into()),
            old_copy: if full {
                OldCopyView::Removed
            } else {
                OldCopyView::None
            },
            attachments: vec![attachment(full)],
        };
        all.extend([
            (
                "mail_scheduled",
                200,
                to_value(lt::ScheduledListView {
                    items: if full { vec![item.clone()] } else { Vec::new() },
                    accounts: if full {
                        vec![lt::ScheduleAbilityView {
                            account_id: "1".into(),
                            can_schedule: false,
                            can_snooze: true,
                            reason: Some("no_saved_password".into()),
                        }]
                    } else {
                        Vec::new()
                    },
                    paused_by_administrator: false,
                }),
                full,
            ),
            (
                "mail_schedule_send",
                200,
                to_value(lt::ScheduleSavedView {
                    saved,
                    item: item.clone(),
                }),
                full,
            ),
            ("mail_scheduled_pause", 200, to_value(item.clone()), full),
            ("mail_scheduled_time", 200, to_value(item.clone()), full),
            (
                "mail_scheduled_send_now",
                200,
                to_value(lt::ScheduledRunView {
                    outcome: if full {
                        lt::RunOutcomeView::Sent
                    } else {
                        lt::RunOutcomeView::NotSent
                    },
                    item: item.clone(),
                }),
                full,
            ),
            ("mail_scheduled_keep", 200, to_value(item), full),
            (
                "mail_snoozed",
                200,
                to_value(lt::SnoozedListView {
                    items: if full {
                        vec![snoozed.clone()]
                    } else {
                        Vec::new()
                    },
                    paused_by_administrator: false,
                }),
                full,
            ),
            (
                "mail_snooze",
                200,
                to_value(lt::SnoozeReportView {
                    snoozed: if full {
                        vec![snoozed.clone()]
                    } else {
                        Vec::new()
                    },
                    failed: if full { vec!["17".into()] } else { Vec::new() },
                }),
                full,
            ),
            ("mail_snooze_time", 200, to_value(snoozed.clone()), full),
            (
                "mail_snooze_wake",
                200,
                to_value(lt::WakeReportView {
                    item: snoozed,
                    to_inbox_instead: full,
                }),
                full,
            ),
            ("mail_snoozed_folder", 200, to_value(place.clone()), full),
            ("mail_set_snoozed_folder", 200, to_value(place), full),
        ]);
    }
    all
}

/// The Send Later and Snooze arguments with every field given.
fn later_arguments() -> Vec<(&'static str, Value)> {
    let draft = drafts_arguments()
        .into_iter()
        .find(|(c, _)| *c == "mail_save_draft")
        .map_or(serde_json::Value::Null, |(_, v)| v["request"].clone());
    vec![
        ("mail_scheduled", to_value(NoArgs {})),
        (
            "mail_schedule_send",
            json!({ "accountId": 1, "request": { "draft": draft,
                "sendAt": 1_800_000_000, "timeZone": "Europe/Berlin", "maySendTwice": true } }),
        ),
        ("mail_scheduled_pause", json!({ "scheduledId": 3 })),
        (
            "mail_scheduled_time",
            json!({ "scheduledId": 3,
                "request": { "sendAt": 1_800_000_000, "timeZone": "UTC", "maySendTwice": true } }),
        ),
        (
            "mail_scheduled_send_now",
            json!({ "scheduledId": 3, "maySendTwice": true }),
        ),
        ("mail_scheduled_keep", json!({ "scheduledId": 3 })),
        ("mail_snoozed", to_value(NoArgs {})),
        (
            "mail_snooze",
            json!({ "folderId": 2, "request": { "messageIds": [16], "conversationIds": [8],
                "wakeAt": 1_800_000_000, "timeZone": "UTC" } }),
        ),
        (
            "mail_snooze_time",
            json!({ "snoozeId": 4,
                "request": { "wakeAt": 1_800_000_000, "timeZone": "UTC" } }),
        ),
        ("mail_snooze_wake", json!({ "snoozeId": 4 })),
        ("mail_snoozed_folder", json!({ "accountId": 1 })),
        (
            "mail_set_snoozed_folder",
            json!({ "accountId": 1, "request": { "create": true, "folderId": 9 } }),
        ),
    ]
}

/// Every error the commands build (the engine's mapped ones included).
/// The drafts answers of their own, and the fields a save names.
fn drafts_errors() -> Vec<CommandError> {
    use wemailit_core::{ErrorCode as C, MailError};
    let mut all = vec![drf::drafts_folder_missing(), drf::mailbox_full()];
    for (code, field) in [
        (C::Refused, wemailit_core::DRAFTS_FOLDER_FIELD),
        (C::ServerRejected, wemailit_core::MAILBOX_FULL_FIELD),
        (C::InvalidInput, "draft_id"),
        (C::InvalidInput, wemailit_core::KEPT_FILES_FIELD),
        (C::TooLarge, wemailit_core::KEPT_FILES_FIELD),
        (C::NotFound, wemailit_core::SAVED_COPY_FIELD),
        (C::Busy, wemailit_core::DRAFT_PACE_FIELD),
        (C::Busy, wemailit_core::DRAFT_MANUAL_PACE_FIELD),
        (C::InvalidInput, "forward_attachments"),
        (C::TooLarge, "draft"),
    ] {
        let problem = if code == C::TooLarge {
            wemailit_core::ForwardProblem::TooLarge
        } else {
            wemailit_core::ForwardProblem::NotFound
        };
        let err = MailError {
            retry_after: (code == C::Busy).then_some(97),
            picture: None,
            code,
            message: "x".into(),
            field: Some(field),
            rejected: Vec::new(),
            auth: None,
            forward: if field == wemailit_core::KEPT_FILES_FIELD
                || field == wemailit_core::SAVED_COPY_FIELD
            {
                vec![(0, problem)]
            } else {
                Vec::new()
            },
        };
        all.push(drf::save_error(
            &err,
            false,
            &wemailit_core::EngineLimits::default(),
        ));
        all.push(super::send::send_error(
            &err,
            &[],
            (false, true),
            &wemailit_core::EngineLimits::default(),
        ));
    }
    // Round two: a choice and Save To Sent.
    for (code, field) in [
        (C::Refused, None),
        (C::ServerRejected, Some(wemailit_core::MAILBOX_FULL_FIELD)),
        (C::Busy, None),
        (C::InvalidInput, Some("draft_id")),
        (C::InvalidInput, Some("other_copy")),
        (C::InvalidInput, None),
    ] {
        let err = MailError {
            retry_after: None,
            picture: None,
            code,
            message: "x".into(),
            field,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        all.push(drf::round_two_error(&err, "Busy."));
    }
    all
}

#[allow(clippy::too_many_lines)] // one error of each kind, as listed
fn errors() -> Vec<CommandError> {
    use wemailit_core::{ErrorCode as C, MailError};
    let mut all = vec![
        CommandError::not_found(),
        CommandError::invalid_body(),
        CommandError::payload_too_large(),
        CommandError::problem("q", "required", "Enter something to search for."),
        CommandError::validation(vec![FieldError {
            field: "to[0].address".into(),
            code: "invalid".into(),
            message: "Not an address.".into(),
        }]),
        CommandError::rate_limited(30),
        CommandError::mail_busy("Busy."),
        CommandError::sync_in_progress(),
        CommandError::internal(),
        CommandError::engine_not_running(),
        super::send::link_not_found(),
        super::mail::images_in_junk(),
        // Every mail command while a linked app is locked (`crate::server_link`).
        CommandError::locked(),
    ];
    all.extend(super::accounts::example_errors());
    all.extend(super::pictures::example_errors());
    all.extend(super::save_all::example_errors());
    {
        use super::tags as tg;
        use wemailit_core::tags::TagRefusal as R;
        for name in ["", &"x".repeat(41), "a\nb"] {
            all.push(tg::checked_name(name).unwrap_err());
        }
        for refusal in [
            R::Full,
            R::NameTaken("Finance".into()),
            R::NotFound,
            R::AlreadyListed,
            R::TooManyRows,
            R::NotOnMail,
        ] {
            all.push(tg::refusal(refusal));
        }
        all.push(tg::folder_read_only());
    }
    for code in [
        C::NotFound,
        C::InvalidInput,
        C::AuthenticationFailed,
        C::ConnectionFailed,
        C::ServerRejected,
        C::TooLarge,
        C::Busy,
        C::Timeout,
        C::OutcomeUnknown,
        C::Internal,
        C::Refused,
    ] {
        let err = MailError {
            retry_after: None,
            picture: None,
            code,
            message: "x".into(),
            field: None,
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        };
        all.push(super::error::mail_error(&err));
        all.push(super::error::action_error(&err));
        all.push(super::send::send_error(
            &err,
            &[],
            (false, false),
            &wemailit_core::EngineLimits::default(),
        ));
        all.push(super::send::send_error(
            &err,
            &[],
            (true, true),
            &wemailit_core::EngineLimits::default(),
        ));
        all.push(drf::save_error(
            &err,
            false,
            &wemailit_core::EngineLimits::default(),
        ));
        all.push(drf::save_error(
            &err,
            true,
            &wemailit_core::EngineLimits::default(),
        ));
        all.push(flt::filters_error(&err, false));
        all.push(flt::filters_error(&err, true));
        all.push(flt::apply_error(&err));
        all.push(vac::vacation_error(&err, false));
        all.push(vac::vacation_error(&err, true));
        all.push(cw::write_error(&err));
        all.push(cwr::write_error(&err));
    }
    // The fields of meetings name themselves.
    for field in ["tell", "answer", "comment", "calendarId", "attendees"] {
        all.push(cwr::write_error(&MailError {
            retry_after: None,
            picture: None,
            code: C::InvalidInput,
            message: "x".into(),
            field: Some(field),
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        }));
    }
    for field in ["folder", "filters.rule"] {
        all.push(flt::apply_error(&MailError {
            retry_after: None,
            picture: None,
            code: C::InvalidInput,
            message: "x".into(),
            field: Some(field),
            rejected: Vec::new(),
            auth: None,
            forward: Vec::new(),
        }));
    }
    all.extend(drafts_errors());

    // Rule problems, as `mail_save_filters` reports them.
    let mut bad: wemailit_core::sieve::Rule = filter_rule().into();
    bad.name = String::new();
    let problems = wemailit_core::sieve::validate_rules(&[bad]).unwrap_err();
    all.push(flt::invalid_rules(&problems));
    all.push(flt::invalid_rule(&problems));

    // Vacation problems, as `mail_save_vacation` reports them.
    let issues = wemailit_core::sieve::prepare_vacation(
        &wemailit_core::sieve::VacationInput {
            enabled: true,
            first_day: Some("2026-12-21".into()),
            last_day: None,
            subject: String::new(),
            message: String::new(),
            days: 0,
            addresses: vec!["x@example.org".into()],
        },
        None,
        "ada@example.org",
        &[],
    )
    .unwrap_err();
    all.push(vac::invalid_vacation(&issues));
    for field in ["vacation.version", wemailit_core::sieve::SCRIPT_FIELD] {
        all.push(vac::vacation_error(
            &MailError {
                retry_after: None,
                picture: None,
                code: if field == "vacation.version" {
                    C::InvalidInput
                } else {
                    C::TooLarge
                },
                message: "x".into(),
                field: Some(field),
                rejected: Vec::new(),
                auth: None,
                forward: Vec::new(),
            },
            true,
        ));
    }
    all
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn every_mail_command_stands_for_one_server_operation() {
    let checker = Checker::new();
    let commands: Vec<&str> = OPERATIONS.iter().map(|(c, ..)| *c).collect();
    assert_eq!(commands, MAIL_COMMANDS);
    for (command, method, path, status) in OPERATIONS {
        let op = checker.operation(method, path);
        assert!(
            !op["responses"][status.to_string()].is_null(),
            "{command}: {path} has no {status}"
        );
    }
}

#[test]
fn every_result_matches_the_contract_and_has_every_field() {
    let checker = Checker::new();
    let mut covered = BTreeSet::new();
    for (command, status, value, full) in results() {
        assert_clean(&checker.result(command, status, &value, full));
        covered.insert(command);
    }
    // Export answers `{ saved, count, skipped }` (the file is saved by the app).
    covered.insert("mail_contacts_export");
    // A reminder dismissed or snoozed answers `null` (the server's 204).
    covered.insert("mail_calendar_reminder_state");
    // A subscription removed and a file forgotten answer `null` (the
    // server's 204).
    covered.insert("mail_calendar_subscription_remove");
    covered.insert("mail_calendar_import_forget");
    // A calendar export answers `{ saved, fileName, count, skipped }` (the
    // file is saved by the app); see
    // `calendar_export_answers_what_the_server_view_counts`.
    covered.insert("mail_calendar_export");
    // A sender removed answers `null` (the server's 204).
    covered.insert("mail_remove_trusted_sender");
    assert_eq!(
        covered.len(),
        MAIL_COMMANDS.len(),
        "a command has no result example"
    );
}

#[test]
fn export_answers_what_the_server_view_counts() {
    let checker = Checker::new();
    let reference = json!({ "$ref": "#/components/schemas/ContactsExportView" });
    let schema = checker.resolve(&reference);
    let saved = to_value(cw::ExportSavedView {
        saved: true,
        count: 3,
        skipped: 1,
    });
    assert_eq!(saved, json!({ "saved": true, "count": 3, "skipped": 1 }));
    for key in ["count", "skipped"] {
        assert_clean(&checker.check(&saved[key], &schema["properties"][key], key, true));
    }
}

#[test]
fn calendar_export_answers_what_the_server_view_counts() {
    let checker = Checker::new();
    let reference = json!({ "$ref": "#/components/schemas/CalendarExportView" });
    let schema = checker.resolve(&reference);
    let saved = to_value(super::calendar_export::CalendarExportSavedView {
        saved: true,
        file_name: "Work.ics".into(),
        count: 3,
        skipped: 1,
        folder: Some("Downloads".into()),
    });
    // `folder` is the desktop app's own (the folder's name only, for the
    // toast); the rest is the server view's.
    assert_eq!(
        saved,
        json!({
            "saved": true,
            "fileName": "Work.ics",
            "count": 3,
            "skipped": 1,
            "folder": "Downloads"
        })
    );
    for key in ["fileName", "count", "skipped"] {
        assert_clean(&checker.check(&saved[key], &schema["properties"][key], key, true));
    }
}

#[test]
fn every_error_is_an_api_error_with_a_listed_status() {
    let checker = Checker::new();
    let api_error = json!({ "$ref": "#/components/schemas/ApiError" });
    // Every status a mail operation of the server lists.
    let mut statuses = BTreeSet::new();
    for (_, method, path, _) in OPERATIONS {
        if let Some(responses) = checker.operation(method, path)["responses"].as_object() {
            statuses.extend(responses.keys().cloned());
        }
    }
    // The server answers `500 internal` on any route without listing it.
    statuses.insert("500".to_owned());
    for err in errors() {
        let mut value = to_value(&err);
        let status = value
            .as_object_mut()
            .and_then(|m| m.remove("status"))
            .and_then(|s| s.as_u64())
            .expect("errors carry their status");
        assert_eq!(status, u64::from(err.status));
        assert_clean(&checker.check(&value, &api_error, &format!("{err:?}"), false));
        assert!(
            statuses.contains(&status.to_string()),
            "{err:?}: {status} is no status of the mail routes"
        );
    }
}

#[test]
fn every_argument_matches_the_request_with_ids_as_strings() {
    let checker = Checker::new();
    let all = full_arguments();
    let commands: Vec<&str> = all.iter().map(|(c, _)| *c).collect();
    assert_eq!(commands, MAIL_COMMANDS);
    for (command, mut args) in all {
        ids_as_strings(&mut args);
        assert_clean(&checker.arguments(command, &args, true));
    }
}

/// The desktop's own parse of one of [`the_smallest_arguments_match_too`]'s arguments.
#[allow(clippy::too_many_lines)]
fn parse_minimal(command: &str, args: &Value) -> Result<(), serde_json::Error> {
    match command {
        "mail_conversations" => serde_json::from_value::<ConversationsArgs>(args.clone()).map(drop),
        "mail_search" => serde_json::from_value::<SearchArgs>(args.clone()).map(drop),
        "mail_set_flags" => serde_json::from_value::<FlagsArgs>(args.clone()).map(drop),
        "mail_move" => serde_json::from_value::<MoveArgs>(args.clone()).map(drop),
        "mail_filters" | "mail_vacation" => {
            serde_json::from_value::<AccountArgs>(args.clone()).map(drop)
        }
        "mail_save_filters" => {
            serde_json::from_value::<flt::SaveFiltersArgs>(args.clone()).map(drop)
        }
        "mail_apply_filter" => {
            serde_json::from_value::<flt::ApplyFilterArgs>(args.clone()).map(drop)
        }
        "mail_save_vacation" => {
            serde_json::from_value::<vac::SaveVacationArgs>(args.clone()).map(drop)
        }
        "mail_contacts_query" => serde_json::from_value::<ct::QueryArgs>(args.clone()).map(drop),
        "mail_contacts_complete" => {
            serde_json::from_value::<ct::CompleteArgs>(args.clone()).map(drop)
        }
        "mail_contacts_senders" => {
            serde_json::from_value::<ct::SendersArgs>(args.clone()).map(drop)
        }
        "mail_contacts_forget_recent" => {
            serde_json::from_value::<ct::ForgetArgs>(args.clone()).map(drop)
        }
        "mail_contacts_recipients" => {
            serde_json::from_value::<ct::RecipientsArgs>(args.clone()).map(drop)
        }
        "mail_contact_create" => {
            serde_json::from_value::<cw::CreateContactRequest>(args["request"].clone()).map(drop)
        }
        "mail_contact_update" => {
            serde_json::from_value::<cw::UpdateContactRequest>(args["request"].clone()).map(drop)
        }
        "mail_contacts_export" => {
            serde_json::from_value::<cw::ExportRequest>(args["request"].clone()).map(drop)
        }
        "mail_list_create" => {
            serde_json::from_value::<cl::CreateListRequest>(args["request"].clone()).map(drop)
        }
        "mail_list_update" => {
            serde_json::from_value::<cl::UpdateListRequest>(args["request"].clone()).map(drop)
        }
        "mail_calendar_search" => serde_json::from_value::<cal::SearchArgs>(args.clone()).map(drop),
        "mail_calendar_free_busy" => {
            serde_json::from_value::<super::calendar_freebusy::FreeBusyArgs>(args.clone()).map(drop)
        }
        "mail_calendar_event_delete" => {
            serde_json::from_value::<cwr::DeleteEventRequest>(args["request"].clone()).map(drop)
        }
        "mail_calendar_event_transfer" => {
            serde_json::from_value::<cwr::TransferEventRequest>(args["request"].clone()).map(drop)
        }
        "mail_calendar_transfer_resolve" => {
            serde_json::from_value::<cwr::ResolveTransferRequest>(args["request"].clone()).map(drop)
        }
        "mail_calendar_event_answer" => {
            serde_json::from_value::<mtg::EventAnswerRequest>(args["request"].clone()).map(drop)
        }
        "mail_calendar_export" => serde_json::from_value::<
            cwr::CalendarRequestArgs<super::calendar_export::CalendarExportRequest>,
        >(args.clone())
        .map(drop),
        "mail_message_invitation_answer" => {
            serde_json::from_value::<mtg::InvitationAnswerRequest>(args["request"].clone())
                .map(drop)
        }
        "mail_save_draft" => serde_json::from_value::<SaveDraftArgs>(args.clone()).map(drop),
        "mail_set_drafts_folder" => {
            serde_json::from_value::<SetDraftsFolderArgs>(args.clone()).map(drop)
        }
        "mail_choose_draft_copy" => {
            serde_json::from_value::<ChooseDraftCopyArgs>(args.clone()).map(drop)
        }
        "mail_save_draft_to_sent" => {
            serde_json::from_value::<SaveToSentArgs>(args.clone()).map(drop)
        }
        "mail_tag_create" => {
            serde_json::from_value::<super::tags::TagCreateArgs>(args.clone()).map(drop)
        }
        "mail_tag_change" => {
            serde_json::from_value::<super::tags::TagChangeArgs>(args.clone()).map(drop)
        }
        "mail_tag_adopt" => {
            serde_json::from_value::<super::tags::TagAdoptArgs>(args.clone()).map(drop)
        }
        "mail_tag_mail" => {
            serde_json::from_value::<super::tags::TagMailArgs>(args.clone()).map(drop)
        }
        "mail_tag_conversations" => {
            serde_json::from_value::<super::tags::TagConversationsArgs>(args.clone()).map(drop)
        }
        "mail_search_server" => serde_json::from_value::<ServerSearchArgs>(args.clone()).map(drop),
        "mail_search_server_open" => {
            serde_json::from_value::<sr::OpenServerHitArgs>(args.clone()).map(drop)
        }
        "mail_saved_search_create" => {
            serde_json::from_value::<sr::CreateArgs>(args.clone()).map(drop)
        }
        "mail_saved_search_change" => {
            serde_json::from_value::<sr::ChangeArgs>(args.clone()).map(drop)
        }
        _ => serde_json::from_value::<SendArgs>(args.clone()).map(drop),
    }
}

#[test]
#[allow(clippy::too_many_lines)] // One entry per command.
fn the_smallest_arguments_match_too() {
    let checker = Checker::new();
    let minimal = [
        ("mail_conversations", json!({ "folderId": 3 })),
        ("mail_search", json!({ "request": { "q": "x" } })),
        (
            "mail_set_flags",
            json!({ "folderId": 3, "request": { "messageIds": [1], "seen": true } }),
        ),
        (
            "mail_move",
            json!({ "folderId": 3, "request": { "messageIds": [1], "target": "trash" } }),
        ),
        (
            "mail_send",
            json!({ "accountId": 1, "request": { "idempotencyKey": "k", "text": "" } }),
        ),
        ("mail_filters", json!({ "accountId": 1 })),
        (
            "mail_save_filters",
            json!({ "accountId": 1, "request": { "version": "none", "rules": [] } }),
        ),
        (
            "mail_apply_filter",
            json!({ "accountId": 1, "request": { "mode": "count", "rule": to_value(filter_rule()) } }),
        ),
        ("mail_vacation", json!({ "accountId": 1 })),
        (
            "mail_save_vacation",
            json!({ "accountId": 1, "request": { "version": "none", "vacation": {
                "enabled": false, "subject": "", "message": "", "days": 7, "addresses": [] } } }),
        ),
        ("mail_contacts_query", json!({ "request": {} })),
        ("mail_contacts_complete", json!({ "request": { "q": "m" } })),
        (
            "mail_contacts_senders",
            json!({ "request": { "senders": [] } }),
        ),
        (
            "mail_contacts_forget_recent",
            json!({ "request": { "all": true } }),
        ),
        (
            "mail_contacts_recipients",
            json!({ "request": { "ids": [21] } }),
        ),
        (
            "mail_contact_create",
            json!({ "bookId": 4, "request": { "fields": {} } }),
        ),
        (
            "mail_contact_update",
            json!({ "contactId": 21, "request": { "revision": "e", "base": {}, "fields": {} } }),
        ),
        (
            "mail_contact_create",
            json!({ "bookId": 4, "request": { "fields": to_value(fields_request(false)) } }),
        ),
        (
            "mail_contacts_export",
            json!({ "request": { "bookId": 4 } }),
        ),
        (
            "mail_list_create",
            json!({ "bookId": 4, "request": { "name": "Crew" } }),
        ),
        ("mail_list_update", json!({ "listId": 30, "request": {} })),
        ("mail_calendar_search", json!({ "request": {} })),
        (
            "mail_calendar_free_busy",
            json!({ "calendarId": 7, "request": {} }),
        ),
        (
            "mail_calendar_export",
            json!({ "calendarId": 7, "request": {} }),
        ),
        (
            "mail_calendar_event_delete",
            json!({ "eventId": 12, "request": { "revision": "e" } }),
        ),
        (
            "mail_calendar_event_transfer",
            json!({ "eventId": 12, "request": { "calendarId": 5, "mode": "copy" } }),
        ),
        (
            "mail_calendar_transfer_resolve",
            json!({ "transferId": 7, "request": { "choice": "check" } }),
        ),
        (
            "mail_calendar_event_answer",
            json!({ "eventId": 12, "request": { "answer": "declined", "revision": "e" } }),
        ),
        (
            "mail_message_invitation_answer",
            json!({ "messageId": 55, "request": { "answer": "declined" } }),
        ),
        (
            "mail_message_invitation_answer",
            json!({ "messageId": 55, "request": { "answer": "accepted", "calendarId": "3" } }),
        ),
        ("mail_save_draft", json!({ "accountId": 1, "request": {} })),
        (
            "mail_choose_draft_copy",
            json!({ "messageId": 15, "request": {
                "draftId": "0123456789abcdef0123456789abcdef", "otherCopyId": 14, "keep": "other" } }),
        ),
        (
            "mail_save_draft_to_sent",
            json!({ "messageId": 15, "request": { "idempotencyKey": "k" } }),
        ),
        (
            "mail_set_drafts_folder",
            json!({ "accountId": 1, "request": { "action": "create" } }),
        ),
        (
            "mail_send",
            json!({ "accountId": 1, "request": { "idempotencyKey": "k", "text": "",
                "draft": { "messageId": 15, "draftId": null } } }),
        ),
        (
            "mail_tag_create",
            json!({ "request": { "name": "Finance" } }),
        ),
        ("mail_tag_change", json!({ "tagId": 4, "request": {} })),
        ("mail_tag_adopt", json!({ "request": { "keyword": "x" } })),
        (
            "mail_tag_mail",
            json!({ "folderId": 3, "request": { "tagId": 4, "add": false } }),
        ),
        ("mail_tag_conversations", json!({ "tagId": 4 })),
        ("mail_search", json!({ "request": { "unread": true } })),
        (
            "mail_search_server",
            json!({ "request": { "accountId": 1, "q": "x" } }),
        ),
        (
            "mail_search_server_open",
            json!({ "request": { "folderId": 3, "uidvalidity": 1, "uid": 1 } }),
        ),
        (
            "mail_saved_search_create",
            json!({ "request": { "name": "A", "query": {} } }),
        ),
        (
            "mail_saved_search_change",
            json!({ "savedSearchId": 7, "request": {} }),
        ),
    ];
    for (command, args) in minimal {
        // The desktop accepts them...
        let parsed = parse_minimal(command, &args);
        assert!(parsed.is_ok(), "{command}: {parsed:?}");
        // ...and so does the server.
        let mut args = args;
        ids_as_strings(&mut args);
        assert_clean(&checker.arguments(command, &args, false));
    }
}

#[test]
fn the_checker_itself_catches_drift() {
    let checker = Checker::new();
    let mut extra = to_value(sent_copy(true));
    extra["surprise"] = json!(1);
    assert!(drifts(&checker.result(
        "mail_sent_copy",
        200,
        &extra,
        false
    )));
    let mut missing = to_value(sent_copy(true));
    missing.as_object_mut().unwrap().remove("folderId");
    assert!(drifts(&checker.result(
        "mail_sent_copy",
        200,
        &missing,
        true
    )));
    let wrong = json!({ "status": "lost", "folderId": null, "messageId": null });
    assert!(drifts(&checker.result(
        "mail_sent_copy",
        200,
        &wrong,
        false
    )));
    let mut ids = json!({ "accountId": 1, "request": { "messageIds": [1, 2] } });
    ids_as_strings(&mut ids);
    assert_eq!(
        ids,
        json!({ "accountId": "1", "request": { "messageIds": ["1", "2"] } })
    );
    // An argument the server has no parameter for.
    assert!(drifts(&checker.arguments(
        "mail_folders",
        &json!({ "accountId": "1", "path": "x" }),
        false
    )));
    // Integers where the server takes strings.
    assert!(drifts(&checker.arguments(
        "mail_folders",
        &json!({ "accountId": 1 }),
        false
    )));
}

#[test]
fn the_account_commands_share_the_server_shapes() {
    use super::accounts::{
        AccountKind, AccountStateView, AccountStatus, AccountView, AddArgs, DetectView, Endpoint,
        Security,
    };
    let checker = Checker::new();
    let endpoint_schema = json!({ "$ref": "#/components/schemas/Endpoint" });
    let account_schema = json!({ "$ref": "#/components/schemas/MailAccountView" });
    let imap = Endpoint {
        host: "mail.example.com".into(),
        port: 993,
        security: Security::Tls,
    };
    let smtp = Endpoint {
        host: "mail.example.com".into(),
        port: 587,
        security: Security::Starttls,
    };
    let view = to_value(AccountView {
        id: "1".into(),
        email: "ada@example.com".into(),
        display_name: "Ada".into(),
        kind: AccountKind::Mailcow,
        imap: imap.clone(),
        smtp: smtp.clone(),
        last_synced_at: Some(1_700_000_000),
        state: Some(AccountStateView {
            status: AccountStatus::Connected,
            at: 1_700_000_000,
        }),
        filter_server: Some(super::accounts::FilterServerView {
            host: "sieve.example.com".into(),
            port: 4190,
        }),
    });
    // The server's account fields, exactly.
    let shared =
        json!({ "id": view["id"], "email": view["email"], "displayName": view["displayName"] });
    assert_clean(&checker.check(&shared, &account_schema, "AccountView", true));
    for value in [&view["imap"], &view["smtp"]] {
        assert_clean(&checker.check(value, &endpoint_schema, "AccountView endpoint", true));
    }
    let detect = to_value(DetectView {
        found: true,
        imap,
        smtp,
    });
    for value in [&detect["imap"], &detect["smtp"]] {
        assert_clean(&checker.check(value, &endpoint_schema, "DetectView endpoint", true));
    }
    // What the server's Endpoint accepts, account_add accepts.
    let args = json!({
        "displayName": "Ada", "email": "ada@example.com", "password": "pw",
        "imap": { "host": "imap.example.com", "port": 143, "security": "starttls" },
        "smtp": { "host": "smtp.example.com", "port": 465, "security": "tls" },
    });
    for name in ["imap", "smtp"] {
        assert_clean(&checker.check(&args[name], &endpoint_schema, name, true));
    }
    assert!(serde_json::from_value::<AddArgs>(args).is_ok());
}
