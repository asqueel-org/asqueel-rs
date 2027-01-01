BEGIN
IF TG_OP = 'UPDATE' AND NEW.document_language IS NOT DISTINCT FROM OLD.document_language
    AND NEW.document_text IS NOT DISTINCT FROM OLD.document_text AND OLD.document_tsv IS NOT NULL THEN
  NEW.document_tsv := OLD.document_tsv;
ELSE
  NEW.document_tsv := to_tsvector(NEW.document_language::regconfig, NEW.document_text);
END IF;
RETURN NEW;
END;
