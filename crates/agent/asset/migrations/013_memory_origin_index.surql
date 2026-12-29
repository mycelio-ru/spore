-- SurrealDB cannot build this index in the transaction that populated user_origin.
DEFINE INDEX memory_entry_origin ON memory_entry FIELDS user_origin;
