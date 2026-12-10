DEFINE TABLE IF NOT EXISTS vehicle SCHEMAFULL;

DEFINE TYPE IF NOT EXISTS vehicle_kind AS 'car' | 'truck';

DEFINE FIELD IF NOT EXISTS color ON TABLE vehicle TYPE string;
DEFINE FIELD IF NOT EXISTS brand ON TABLE vehicle TYPE string;
DEFINE FIELD IF NOT EXISTS kind ON TABLE vehicle TYPE vehicle_kind;
DEFINE FIELD IF NOT EXISTS created_at ON TABLE vehicle TYPE datetime DEFAULT time::now() READONLY;
DEFINE FIELD IF NOT EXISTS updated_at ON TABLE vehicle TYPE datetime VALUE time::now();

DEFINE TABLE IF NOT EXISTS detection SCHEMAFULL;

DEFINE FIELD IF NOT EXISTS embedding ON TABLE detection TYPE array<float, 2048>;
DEFINE FIELD IF NOT EXISTS vehicle ON TABLE detection TYPE record<vehicle>;
DEFINE FIELD IF NOT EXISTS created_at ON TABLE detection TYPE datetime DEFAULT time::now() READONLY;
DEFINE FIELD IF NOT EXISTS updated_at ON TABLE detection TYPE datetime VALUE time::now();

DEFINE INDEX IF NOT EXISTS detection_embedding_idx ON TABLE detection FIELDS embedding HNSW DIMENSION 2048 DIST COSINE TYPE F64;