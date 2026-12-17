//! Diesel's view of the tables `store::SCHEMA` creates; keep the two in step.
//! `rowid` is SQLite's own row number: the order rows were inserted in.

diesel::table! {
    account (id) {
        id -> Integer,
        pickle -> Text,
    }
}

diesel::table! {
    settings (key) {
        key -> Text,
        value -> Text,
    }
}

diesel::table! {
    chats (id) {
        id -> BigInt,
        my_inbox_key -> Binary,
        my_inbox -> Text,
        my_inbox_pub -> Text,
        peer_identity -> Nullable<Text>,
        peer_inbox -> Nullable<Text>,
        peer_inbox_pub -> Nullable<Text>,
        peer_ticket -> Nullable<Text>,
        session -> Nullable<Text>,
        paired -> Bool,
        pq_secret -> Nullable<Binary>,
        pq_send -> Nullable<Binary>,
        pq_recv -> Nullable<Binary>,
        name -> Nullable<Text>,
    }
}

diesel::table! {
    messages (chat_id, id) {
        rowid -> BigInt,
        chat_id -> BigInt,
        id -> Text,
        outgoing -> Bool,
        text -> Text,
        sent_at -> BigInt,
        seen -> Bool,
        read_by_peer -> Bool,
    }
}

diesel::table! {
    outbox (hash) {
        rowid -> BigInt,
        hash -> Text,
        chat_id -> BigInt,
        blob -> Binary,
        wake -> Bool,
        at -> BigInt,
    }
}

diesel::table! {
    received (hash) {
        hash -> Text,
        chat_id -> BigInt,
        at -> BigInt,
    }
}

diesel::table! {
    pq_skipped (chat_id, counter) {
        chat_id -> BigInt,
        counter -> BigInt,
        key -> Binary,
    }
}

diesel::table! {
    held (rowid) {
        rowid -> BigInt,
        chat_id -> BigInt,
        blob -> Binary,
    }
}

diesel::joinable!(outbox -> chats (chat_id));
diesel::allow_tables_to_appear_in_same_query!(chats, messages, outbox);
