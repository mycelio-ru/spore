DEFINE ANALYZER memory_text TOKENIZERS class, blank FILTERS lowercase;
DEFINE INDEX memory_version_text ON TABLE memory_version FIELDS content FULLTEXT ANALYZER memory_text BM25;
