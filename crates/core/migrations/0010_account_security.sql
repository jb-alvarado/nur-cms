ALTER TABLE auth_users ADD COLUMN session_version bigint NOT NULL DEFAULT 0;
ALTER TABLE configuration ADD COLUMN password_reset_generation uuid NOT NULL DEFAULT gen_random_uuid();
ALTER TABLE public.mail_queue ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();

CREATE TABLE auth_password_resets (
    user_id integer NOT NULL REFERENCES auth_users (id) ON DELETE CASCADE,
    token_hash bytea PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    account_updated_at timestamptz NOT NULL,
    requested_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '30 minutes',
    mail_job_key text UNIQUE,
    key_generation uuid
);

CREATE INDEX auth_password_resets_user_id_idx ON auth_password_resets (user_id);

CREATE FUNCTION rotate_password_reset_generation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.jwt_secret IS DISTINCT FROM OLD.jwt_secret THEN
        NEW.password_reset_generation := gen_random_uuid();
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER configuration_password_reset_generation
    BEFORE UPDATE OF jwt_secret ON configuration
    FOR EACH ROW EXECUTE FUNCTION rotate_password_reset_generation();
