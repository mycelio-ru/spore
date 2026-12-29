DEFINE TABLE memory SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD created_at ON memory TYPE datetime;
DEFINE FIELD cloned_from ON memory TYPE option<record<memory>>;
DEFINE FIELD cloned_at ON memory TYPE option<datetime>;
DEFINE FIELD state ON memory TYPE string;
DEFINE INDEX memory_origin ON memory FIELDS cloned_from;

DEFINE TABLE memory_scope SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD memory ON memory_scope TYPE record<memory>;
DEFINE FIELD kind ON memory_scope TYPE 'user' | 'agent' | 'named' | 'shared';
DEFINE FIELD subject ON memory_scope TYPE string;
DEFINE FIELD created_at ON memory_scope TYPE datetime;
DEFINE INDEX scope_owner ON memory_scope FIELDS memory, kind, subject UNIQUE;
DEFINE INDEX scope_subject ON memory_scope FIELDS kind, subject;

DEFINE TABLE memory_entry SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD scope ON memory_entry TYPE record<memory_scope>;
DEFINE FIELD current_version ON memory_entry TYPE int;
DEFINE FIELD created_at ON memory_entry TYPE datetime;
DEFINE FIELD updated_at ON memory_entry TYPE datetime;
DEFINE FIELD pinned ON memory_entry TYPE bool;
DEFINE INDEX entry_updated ON memory_entry FIELDS scope, updated_at;

DEFINE TABLE memory_version SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD entry ON memory_version TYPE record<memory_entry>;
DEFINE FIELD version ON memory_version TYPE int;
DEFINE FIELD key ON memory_version TYPE option<string>;
DEFINE FIELD kind ON memory_version TYPE string;
DEFINE FIELD content ON memory_version TYPE string | object | array | number | bool | null FLEXIBLE;
DEFINE FIELD tags ON memory_version TYPE array<string>;
DEFINE FIELD metadata ON memory_version TYPE object FLEXIBLE;
DEFINE FIELD importance ON memory_version TYPE number;
DEFINE FIELD expires_at ON memory_version TYPE option<datetime>;
DEFINE FIELD source ON memory_version TYPE object FLEXIBLE;
DEFINE FIELD artifacts ON memory_version TYPE array<record<agent_artifact_version>>;
DEFINE FIELD created_at ON memory_version TYPE datetime;
DEFINE INDEX memory_version_number ON memory_version FIELDS entry, version UNIQUE;
DEFINE INDEX memory_version_key ON memory_version FIELDS key;
DEFINE INDEX memory_version_kind ON memory_version FIELDS kind;
DEFINE INDEX memory_version_expiry ON memory_version FIELDS expires_at;

DEFINE TABLE memory_embedding SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD version ON memory_embedding TYPE record<memory_version>;
DEFINE FIELD model ON memory_embedding TYPE string;
DEFINE FIELD vector ON memory_embedding TYPE array<float>;
DEFINE FIELD created_at ON memory_embedding TYPE datetime;
DEFINE INDEX embedding_version ON memory_embedding FIELDS version UNIQUE;

DEFINE TABLE memory_relation TYPE RELATION IN memory_entry OUT memory_entry ENFORCED SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD scope ON memory_relation TYPE record<memory_scope>;
DEFINE FIELD kind ON memory_relation TYPE string;
DEFINE FIELD source ON memory_relation TYPE object FLEXIBLE;
DEFINE FIELD created_at ON memory_relation TYPE datetime;
DEFINE INDEX relation_from ON memory_relation FIELDS scope, in, kind;
DEFINE INDEX relation_to ON memory_relation FIELDS scope, out, kind;

DEFINE TABLE memory_extraction SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD scope ON memory_extraction TYPE record<memory_scope>;
DEFINE FIELD task ON memory_extraction TYPE record<agent_task>;
DEFINE FIELD first_seq ON memory_extraction TYPE int;
DEFINE FIELD last_seq ON memory_extraction TYPE int;
DEFINE FIELD state ON memory_extraction TYPE string;
DEFINE FIELD limits ON memory_extraction TYPE object FLEXIBLE;
DEFINE FIELD usage ON memory_extraction TYPE object FLEXIBLE;
DEFINE FIELD error ON memory_extraction TYPE option<object> FLEXIBLE;
DEFINE FIELD updated_at ON memory_extraction TYPE datetime;
DEFINE INDEX extraction_range ON memory_extraction FIELDS scope, task, first_seq, last_seq UNIQUE;
DEFINE INDEX extraction_state ON memory_extraction FIELDS state, updated_at;
