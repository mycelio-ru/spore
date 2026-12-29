DEFINE TABLE agent_artifact_pending SCHEMAFULL PERMISSIONS NONE;
DEFINE FIELD owner ON agent_artifact_pending TYPE record<agent>;
DEFINE FIELD volume ON agent_artifact_pending TYPE string;
DEFINE FIELD path ON agent_artifact_pending TYPE string;
DEFINE FIELD size ON agent_artifact_pending TYPE int;
DEFINE FIELD checksum ON agent_artifact_pending TYPE string;
DEFINE FIELD phase ON agent_artifact_pending TYPE 'writing' | 'discarding' | 'published';
