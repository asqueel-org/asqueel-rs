BEGIN
IF TG_OP = 'DELETE' THEN
  IF OLD.orphan_since IS NOT NULL AND NOT OLD.is_foreign_document AND NOT OLD.deleting THEN
    RAISE EXCEPTION 'Managed attachment still in trash';
  END IF;
  RETURN OLD;
ELSIF TG_OP = 'INSERT' THEN
  IF NEW.ref_count <> 0 OR NEW.orphan_since IS NOT NULL OR NEW.deleting THEN
    RAISE EXCEPTION 'Invalid initial attachment state';
  END IF;
  IF (NEW.filepath IS NULL) = (NEW.external_url IS NULL)
     OR btrim(coalesce(NEW.filepath, NEW.external_url)) = ''
     OR (NEW.external_url IS NOT NULL AND NOT NEW.is_foreign_document) THEN
    RAISE EXCEPTION 'Expected a file path or a foreign URL';
  END IF;
ELSIF TG_OP = 'UPDATE' THEN
  IF NEW.filepath IS DISTINCT FROM OLD.filepath OR NEW.id IS DISTINCT FROM OLD.id
     OR NEW.external_url IS DISTINCT FROM OLD.external_url
     OR NEW.is_foreign_document IS DISTINCT FROM OLD.is_foreign_document THEN
    RAISE EXCEPTION 'Attachment identity is immutable';
  END IF;
  IF NEW.ref_count < 0 OR (NEW.ref_count > 0 AND NEW.orphan_since IS NOT NULL)
     OR (NEW.deleting AND (NEW.orphan_since IS NULL OR NEW.is_foreign_document))
     OR (OLD.deleting AND NOT NEW.deleting)
     OR (pg_trigger_depth() = 1 AND (NEW.ref_count <> OLD.ref_count
          OR NEW.orphan_since IS DISTINCT FROM OLD.orphan_since)) THEN
    RAISE EXCEPTION 'Invalid attachment state';
  END IF;
END IF;
RETURN NEW;
END;
