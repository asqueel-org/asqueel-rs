BEGIN
EXECUTE format('UPDATE _asql_.attachment_file f
    SET ref_count = f.ref_count - removed.n,
        orphan_since = CASE WHEN f.ref_count = removed.n THEN clock_timestamp() END
   FROM (SELECT file_id, count(*) AS n FROM %s GROUP BY file_id) removed
  WHERE f.id = removed.file_id', TG_RELID::regclass);
RETURN NULL;
END;
