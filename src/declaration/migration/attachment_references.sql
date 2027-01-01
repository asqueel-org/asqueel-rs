BEGIN
IF TG_OP = 'UPDATE' THEN
  IF NEW.file_id IS NOT DISTINCT FROM OLD.file_id THEN RETURN NULL; END IF;
  PERFORM id FROM _asql_.attachment_file
    WHERE id IN (OLD.file_id, NEW.file_id) ORDER BY id FOR NO KEY UPDATE;
END IF;
IF TG_OP <> 'DELETE' THEN
  UPDATE _asql_.attachment_file
     SET ref_count = ref_count + 1, orphan_since = NULL
   WHERE id = NEW.file_id AND NOT deleting;
  IF NOT FOUND THEN RAISE EXCEPTION 'Attachment file unavailable'; END IF;
END IF;
IF TG_OP <> 'INSERT' THEN
  UPDATE _asql_.attachment_file
     SET ref_count = ref_count - 1,
         orphan_since = CASE WHEN ref_count = 1 THEN clock_timestamp() END
   WHERE id = OLD.file_id AND ref_count > 0;
  IF NOT FOUND THEN RAISE EXCEPTION 'Invalid attachment reference count'; END IF;
END IF;
RETURN NULL;
END;
