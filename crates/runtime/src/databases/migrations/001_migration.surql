DEFINE TABLE migration SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD name ON migration TYPE string;
DEFINE FIELD checksum ON migration TYPE string;
DEFINE FIELD applied_at ON migration TYPE datetime;
