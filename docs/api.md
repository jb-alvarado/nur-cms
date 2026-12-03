# Backend API

This reference documents the HTTP API of the current `nur-cms` backend. The
examples use `http://127.0.0.1:8777` as the base URL.

## Basics

### Prefixes and formats

- Authentication: `/auth`
- REST API: `/api`
- Server-Sent Events: `/sse`
- Uploaded files: `/uploads`
- JSON requests require `Content-Type: application/json`.
- Timestamps use RFC 3339, for example `2026-08-24T12:30:00Z`.
- Collection routes mounted through an Axum nested router use the mount path
  without a trailing slash, for example `/api/comments`.

The backend serves `/uploads/*` itself in debug mode and when the
`--serve-static` option is enabled. In other production configurations, the
upstream web server must expose the configured storage directory under this
URL prefix.

For HLS videos, the public media response contains one `video_variants` entry
with `kind: "hls"` and a `filename` ending in `/master.m3u8`. The generated
article HTML includes a `<video data-hls-src="…">` element with an HLS source.
Sites can use the `data-hls-src` URL with an HLS player where the browser lacks
native HLS support. Playlists and fMP4 files are stored in the same directory.

### Authentication

Protected endpoints expect an access token:

```http
Authorization: Bearer <access-token>
```

A request without an `Authorization` header is treated as `guest`. A malformed
header or an invalid or expired access token results in `401 Unauthorized`,
even if the endpoint itself is public.

The built-in roles are:

- `admin`
- `author`
- `user`
- `guest`

For built-in core endpoints, custom roles can currently read only their own
user profile and request an SSE UUID. Plugins may explicitly grant routes to
custom role names in their manifests.

### Standard responses

Unless documented otherwise, collection endpoints use this response format:

```json
{
    "count": 123,
    "next": "/api/content/entries?limit=20&offset=20",
    "previous": null,
    "results": []
}
```

`next` and `previous` are `null` when the corresponding page does not exist.
Only fields requested through `fields` are returned. Empty optional fields may
be omitted from the JSON response.

Successful inserts return the numeric ID as a JSON value:

```json
42
```

Successful updates and deletes usually return `200 OK` with an empty body.
`POST /auth/logout` returns `204 No Content`.

### Errors

API errors usually have this format:

```json
{
    "error": "Error message"
}
```

For some domain errors, the authentication endpoints use this format instead:

```json
{
    "detail": "Error message"
}
```

Relevant status codes:

| Status | Meaning                                                      |
| ------ | ------------------------------------------------------------ |
| `400`  | Invalid query parameters, JSON data, or upload metadata      |
| `401`  | Invalid or expired access token                              |
| `403`  | Login failed or the current role is not permitted            |
| `404`  | Resource not found; the response body is empty               |
| `409`  | Conflict, such as a duplicate slug or detected spam          |
| `422`  | Unsupported field or unprocessable resource                  |
| `429`  | Rate limit exceeded                                          |
| `500`  | Internal error; details are available only in the server log |
| `503`  | A dependency such as email or 2FA is unavailable             |

### Pagination, field selection, and ordering

Most GET collections support:

| Parameter  | Default            | Description                                                  |
| ---------- | ------------------ | ------------------------------------------------------------ |
| `limit`    | `50`               | Number of results; allowed range is `1` to `200`             |
| `offset`   | `0`                | Starting position; allowed range is `0` to `1000000`         |
| `fields`   | all default fields | Comma-separated field selection                              |
| `ordering` | `created_at DESC`  | Comma-separated ordering, for example `name ASC,-created_at` |
| `id`       | –                  | Numeric ID filter where supported                            |
| `search`   | –                  | Resource-specific search                                     |

Ordering fields must belong to the requested resource. Unsupported ordering
fields are ignored. If every value in `fields` is invalid, the backend falls
back to the default fields.

Available fields:

| Resource       | `fields` values                                                                                  |
| -------------- | ------------------------------------------------------------------------------------------------ |
| Roles          | `id,name`                                                                                        |
| Users          | `id,email,username,first_name,last_name,created_at,updated_at,last_login,role`                   |
| Locales        | `id,code,name,tsv_dict`                                                                          |
| Content types  | `id,name,slug,order_index,use_meta,entry_default_status,entry_hidden_fields`                     |
| Categories     | `id,group_id,locale_id,name,slug,status,media_id,media,group_members`                            |
| Tags           | `id,name,slug`                                                                                   |
| Authors        | `id,first_name,last_name,slug,bio,media_id,media`                                                |
| Entries        | See “Content entries”                                                                            |
| Comments       | `id,entry_id,parent_id,user_id,author_name,author_email,text,status,created_at,updated_at,entry` |
| Media          | `id,alt,filename,path,type,width,height,size,uploaded_by,created_at,media_variants`              |
| Node templates | `id,name,data,schema`                                                                            |
| Mail targets   | `id,name,subject,recipients,allow_html,allow_dynamic_recipient`                                  |

## Authentication and token rotation

### `POST /auth/login`

Public. Verifies a username and password. The request body is limited to 16
KiB.

```json
{
    "username": "admin",
    "password": "secret"
}
```

When SMTP and 2FA are configured and 2FA has not been disabled through the
startup option, the backend sends a seven-digit code by email:

```json
{
    "detail": "Verification code sended to email!"
}
```

The code is valid for five minutes. Without active email-based 2FA, the
endpoint immediately returns an access and refresh token:

```json
{
    "access": "<jwt>",
    "refresh": "<jwt>"
}
```

### Password recovery

The login page accepts a username or email address at `POST /auth/forgot-password`
with a JSON body containing `login`. The endpoint returns `204` for known and
unknown accounts, including requests within the two-minute account cooldown.
Enable `authentication.password_reset_enabled` (default `false`) and configure
`server.public_url` and the CMS SMTP settings to enable delivery. Both endpoints
return `404` while password recovery is disabled. Links
use the configured URL and carry a one-time token in the URL fragment. The API
queues the request before responding. The worker looks up the account, applies
the cooldown and retries delivery across CMS restarts while the link is valid.
Rotating the JWT signing key invalidates outstanding reset links.

Send the `token` and new `password` as JSON to `POST /auth/reset-password`. A token
expires after 30 minutes. Requesting another link leaves earlier links valid
until their own expiration. Successful confirmation returns `204` and
revokes existing access tokens, refresh tokens and reset links for the account.
The same revocation applies to password changes from the admin UI and CLI.
If the optional bearer token belongs to the account that was reset, the response includes
`X-Password-Reset-Sign-Out: 1` so the admin UI can clear that session. The user
signs in again through the usual login and verification flow.

### `POST /auth/verify`

Public. Completes a previously initiated 2FA login.

```json
{
    "username": "admin",
    "code": "1234567"
}
```

On success, the response is the same token pair returned by `/auth/login`.
After five failed attempts, the stored code is discarded.

### `POST /auth/refresh`

Public. Exchanges a valid refresh token for a new token pair and atomically
rotates the refresh token in the database.

```json
{
    "refresh": "<refresh-token>"
}
```

The backend rejects refresh tokens that have already been used, revoked,
expired, or are otherwise invalid. A successful response contains both
`access` and `refresh`; the client must replace both stored tokens.

### `POST /auth/logout`

Public. Revokes the current token family using the refresh token. The endpoint
is intentionally idempotent and also returns `204 No Content` for an already
invalid token.

```json
{
    "refresh": "<refresh-token>"
}
```

## Content entries

### Routes

| Method   | Path                                 | Access            | Description                                  |
| -------- | ------------------------------------ | ----------------- | -------------------------------------------- |
| `GET`    | `/api/content/entries`               | Public            | Paginated entry list                         |
| `GET`    | `/api/content/entries/{type}/{slug}` | Public            | Single entry by content-type and entry slug  |
| `GET`    | `/api/content/entries/facets`        | Public            | Available filter facets with result counts   |
| `POST`   | `/api/content/entries`               | `admin`, `author` | Create an entry including nodes and metadata |
| `PUT`    | `/api/content/entries/{id}`          | `admin`, `author` | Update an entry, its nodes, and metadata     |
| `DELETE` | `/api/content/entries/{id}`          | `admin`, `author` | Delete an entry                              |

GET requests without the `admin` or `author` role return only entries with
`status=published`. Administrators and authors can also retrieve drafts and
archived entries and filter by `status`.

### List filters

In addition to pagination, `fields`, and `ordering`, the entry list supports:

| Parameter         | Description                                                                                                                                                          |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `type`            | Content-type slug                                                                                                                                                    |
| `type_id`         | Content-type ID                                                                                                                                                      |
| `exclude_types`   | Comma-separated content-type IDs to exclude                                                                                                                          |
| `locale`          | Locale code                                                                                                                                                          |
| `locale_id`       | Locale ID                                                                                                                                                            |
| `category`        | Category slug                                                                                                                                                        |
| `tag`             | Tag slug                                                                                                                                                             |
| `author`          | Author slug                                                                                                                                                          |
| `slug`            | Exact entry slug                                                                                                                                                     |
| `status`          | `draft`, `published`, or `archived`; always overridden for public access                                                                                             |
| `id`              | Entry ID                                                                                                                                                             |
| `group_id`        | Translation group ID                                                                                                                                                 |
| `grouped`         | Return results grouped by `group_id` when `true`                                                                                                                     |
| `search`          | Search titles, authors, and localized node full text                                                                                                                 |
| `data`            | Node-data containment filter, e.g. `hidden:true` or `featured:true,priority:2`; repeat it for independent AND filters, such as `data=hidden:true&data=mainpage:true` |
| `created_after`   | Inclusive lower bound for `created_at`                                                                                                                               |
| `created_before`  | Exclusive upper bound for `created_at`                                                                                                                               |
| `start_time`      | Lower time bound for content metadata                                                                                                                                |
| `end_time`        | Upper time bound for content metadata                                                                                                                                |
| `output_type`     | `ast`, `html`, or `markdown`; only `admin`/`author` may override it                                                                                                  |
| `character_limit` | AST text limit from `1` to `100000` characters                                                                                                                       |
| `node`            | Exact node names or `@text`, comma-separated; `node_name` is an alias                                                                                                |
| `node_limit`      | Return at most `1` to `1000` nodes per entry; `blocks_limit` is an alias                                                                                             |
| `blocks_random`   | Select nodes randomly instead of by their order                                                                                                                      |

Within `node`, the reserved value `@text` selects every node whose stored
`text` value is not null, regardless of its name. It can be combined with
stored names, for example `node=block,@text`. The selector only
affects filtering; it does not replace a null `name` in the response.

Each `data` occurrence matches one node and combines its comma-separated
fields with AND. Repeated `data` parameters are also combined with AND, but
may match different nodes of the same entry. Requests accept at most eight
`data` parameters, 16 fields per parameter, and 2048 bytes per parameter.
Values use JSON scalar or structured syntax; unquoted values are strings.

Entry fields:

```text
id,group_id,category_id,locale_id,media_id,slug,status,type,tags,meta,
title,created_at,updated_at,group_members,media,comment_count
```

Nested fields use dot notation:

```text
author.id,author.first_name,author.last_name,author.slug,author.bio,
author.media_id,author.media

category.id,category.group_id,category.locale_id,category.name,
category.slug,category.status,category.media_id,category.media,
category.group_members

node.id,node.entry_id,node.order_index,node.blocks,node.name,node.text,
node.ast,node.html,node.data,node.template_id,node.media_id,node.parent_id,node.media,node.embeds
```

`node.text`, `node.ast`, and `node.html` internally select the same stored
Markdown text. The actual response field depends on `output_type`:

- `markdown`: `text`
- `html`: `html`
- `ast`: `ast`

Raw HTML in stored Markdown is escaped by `html` output. For backward compatibility, `ast` currently retains
raw HTML in nodes with `type: "html"`. These nodes are deprecated and will be removed in a future release for
security. Clients must treat their values as untrusted text and must not pass them to `innerHTML`, `v-html`, or
an equivalent API without a suitable HTML sanitizer. New content should use Markdown syntax instead.

Videos use the standard Markdown image syntax, for example
`![Short clip](/uploads/clip.mp4)`. URLs ending in `mp4`, `m4v`, `mov`,
`webm`, `ogv`, or `ogg` are returned as `video` nodes in AST output and
rendered as safe `<video controls>` elements in HTML output. Other URLs keep
their normal image behavior.

For HTML output, CMS media linked from Markdown automatically uses completed
variants: image variants become a responsive `<picture>` with a `srcset` per
available image format. Processed videos expose all variants as a JSON array in
the `data-sources` attribute. Each object contains `src`, `type`, the browser
codec identifier (`avc1`, `vp09`, or `av01` where known), `width`, and `height`.
Client-side JavaScript must parse this attribute and select a suitable variant;
browsers do not process `data-sources` themselves. The regular `<source>`
fallback is the largest available H.264 variant, or the largest available
variant when H.264 is unavailable. URLs not linked to CMS media, and CMS media
without variants, use the original image or video URL. Generated image sources
never exceed the largest configured image resolution; images smaller than all
configured resolutions receive one variant at their original dimensions. With
no configured image resolution, processing retains one original-size variant.

Example:

```http
GET /api/content/entries?type=article&locale=en&status=published&fields=id,title,slug,node.html&ordering=-created_at&limit=20
```

### Single entry

```http
GET /api/content/entries/article/my-article?fields=id,title,slug,node.ast
```

The response is an entry object directly, not wrapped in `results`. When no
matching published entry exists, the endpoint returns `404` with an empty
body.

### Facets

```http
GET /api/content/entries/facets?type=article&locale=en&category=ideas&tag=vue&author=max&search=axum
```

All parameters are optional. Facets consider published entries only. Each
facet ignores its own active filter while applying all other filters. This
keeps alternative values within the same facet selectable.

```json
{
    "categories": [{ "name": "Ideas", "slug": "ideas", "count": 9 }],
    "tags": [{ "name": "Vue", "slug": "vue", "count": 12 }],
    "authors": [
        {
            "first_name": "Max",
            "last_name": null,
            "slug": "max",
            "count": 4
        }
    ],
    "locales": [{ "code": "en", "name": "English", "count": 15 }]
}
```

### Writing entries

A typical insert request:

```json
{
    "title": "Example",
    "slug": "example",
    "locale_id": 1,
    "category_id": 1,
    "media_id": null,
    "status": "draft",
    "type_id": 1,
    "nodes": [
        {
            "name": "intro",
            "text": "Markdown content",
            "data": null,
            "media_id": null
        },
        {
            "blocks": [
                { "name": "block", "text": "Parent block" },
                { "name": "item", "text": "Child block" }
            ]
        }
    ],
    "meta": {
        "start_time": "2026-08-24T12:00:00Z",
        "end_time": null
    }
}
```

The server sets `created_by`, `updated_by`, `created_at`, `updated_at`, node
`entry_id`, and node `order_index`. When a slug conflicts within the same
content type and locale, the backend appends a random suffix.

Scalar entry fields are optional during updates. When `nodes` is present, the
complete node list is synchronized and omitted existing nodes are deleted.
Existing nodes must include their `id`. Metadata is inserted or updated using
the entry ID.

## Content types, categories, tags, and authors

### Content types

| Method   | Path                      | Access  |
| -------- | ------------------------- | ------- |
| `GET`    | `/api/content/types`      | Public  |
| `POST`   | `/api/content/types`      | `admin` |
| `PUT`    | `/api/content/types/{id}` | `admin` |
| `DELETE` | `/api/content/types/{id}` | `admin` |

Body fields: `name`, `slug`, `order_index`, `use_meta`.

```json
{
    "name": "Note",
    "slug": "note",
    "order_index": 4,
    "use_meta": false
}
```

### Categories

| Method   | Path                           | Access                                            |
| -------- | ------------------------------ | ------------------------------------------------- |
| `GET`    | `/api/content/categories`      | Public; only `published` without `admin`/`author` |
| `POST`   | `/api/content/categories`      | `admin`, `author`                                 |
| `PUT`    | `/api/content/categories/{id}` | `admin`, `author`                                 |
| `DELETE` | `/api/content/categories/{id}` | `admin`, `author`                                 |

Additional GET filters: `id`, `locale_id`, `locale`, `slug`, `status`,
`group_id`, `grouped`, and `search`. Body fields: `group_id`, `locale_id`,
`name`, `slug`, `status`, and `media_id`.

```json
{
    "locale_id": 1,
    "name": "Ideas",
    "slug": "ideas",
    "status": "published",
    "media_id": null
}
```

### Tags

| Method | Path                     | Access            |
| ------ | ------------------------ | ----------------- |
| `GET`  | `/api/content/tags`      | Public            |
| `POST` | `/api/content/tags`      | `admin`, `author` |
| `PUT`  | `/api/content/tags/{id}` | `admin`, `author` |

Body fields: `name`, `slug`.

### Authors

| Method   | Path                        | Access            |
| -------- | --------------------------- | ----------------- |
| `GET`    | `/api/content/authors`      | Public            |
| `POST`   | `/api/content/authors`      | `admin`, `author` |
| `PUT`    | `/api/content/authors/{id}` | `admin`, `author` |
| `DELETE` | `/api/content/authors/{id}` | `admin`, `author` |

Additional GET filters: `id`, `search`, `created_after`, and `created_before`.
Body fields: `first_name`, `last_name`, `slug`, `bio`, and `media_id`.
`first_name` and `slug` are required; `last_name` may be `null`.

```json
{
    "first_name": "Max",
    "last_name": null,
    "slug": "max",
    "bio": null,
    "media_id": null
}
```

### Entry associations

| Method   | Path                                                 | Access            | Body                           |
| -------- | ---------------------------------------------------- | ----------------- | ------------------------------ |
| `POST`   | `/api/content/entries/tag`                           | `admin`, `author` | `{"entry_id":1,"tag_id":2}`    |
| `DELETE` | `/api/content/entries/{entry_id}/tag/{tag_id}`       | `admin`, `author` | –                              |
| `POST`   | `/api/content/entries/author`                        | `admin`, `author` | `{"entry_id":1,"author_id":2}` |
| `DELETE` | `/api/content/entries/{entry_id}/author/{author_id}` | `admin`, `author` | –                              |

When the last association of a tag is deleted, the backend currently also
deletes the now-unused tag record.

## Locales and full-text search languages

| Method   | Path                | Access            | Description                                          |
| -------- | ------------------- | ----------------- | ---------------------------------------------------- |
| `GET`    | `/api/locales`      | Public            | List locales                                         |
| `POST`   | `/api/locales`      | `admin`           | Create a locale                                      |
| `PUT`    | `/api/locales/{id}` | `admin`           | Update a locale                                      |
| `DELETE` | `/api/locales/{id}` | `admin`           | Delete a locale                                      |
| `GET`    | `/api/ts-language`  | `admin`, `author` | List available PostgreSQL text-search configurations |

Locale body:

```json
{
    "code": "en",
    "name": "English",
    "tsv_dict": "english"
}
```

`tsv_dict` must name a text-search configuration available in PostgreSQL.

## Comments

| Method   | Path                 | Access                                                    |
| -------- | -------------------- | --------------------------------------------------------- |
| `GET`    | `/api/comments`      | Restricted public view; full access for `admin`, `author` |
| `POST`   | `/api/comments`      | Public                                                    |
| `PUT`    | `/api/comments/{id}` | `admin`, `author`                                         |
| `DELETE` | `/api/comments/{id}` | `admin`, `author`                                         |

Administrators and authors can filter by `id`, `entry_id`, `slug`, `status`,
and `search`. Public GET requests must include `slug=<entry-slug>`. They return
only approved comments and only the fields `id`, `author_name`, `text`,
`created_at`, and `parent_id`.

Anonymous comment:

```json
{
    "entry_id": 42,
    "parent_id": null,
    "author_name": "Ada",
    "author_email": "ada@example.org",
    "text": "My comment"
}
```

Guests must provide `author_name` and `author_email`. The backend validates the
email address and checks the text for spam; new comments receive the `pending`
status. Authenticated users do not need to provide name or email fields. Text
must not be empty and is limited to 20,000 characters; names are limited to
160 characters.

Update fields: `entry_id`, `parent_id`, `user_id`, `author_name`,
`author_email`, `text`, `status`, and `updated_at`. The backend sets
`updated_at` itself.

## Media and uploads

### Media management

| Method   | Path              | Access                    |
| -------- | ----------------- | ------------------------- |
| `GET`    | `/api/media`      | `admin`, `author`, `user` |
| `PUT`    | `/api/media/{id}` | `admin`, `author`         |
| `DELETE` | `/api/media/{id}` | `admin`, `author`         |
| `POST`   | `/api/media/{id}/retry-video` | `admin`, `author` |
| `PUT`    | `/api/media/{id}/thumbnail` | `admin`, `author` |
| `POST`   | `/api/media/{id}/regenerate-thumbnail` | `admin`, `author` |

Additional GET filters:

- `id`: media ID
- `search`: filename substring
- `media_type`: comma-separated top-level MIME types, for example
  `image,video`

An update accepts only `alt` and `filename`:

```json
{
    "alt": "Description of the image",
    "filename": "new-name.webp"
}
```

The file extension cannot be changed. Deleting a media record removes the
original file, its variants, and the database record.

For a video, `PUT /api/media/{id}/thumbnail` selects an existing raster image
as a replacement poster. The request body is:

```json
{
    "media_id": 42
}
```

The CMS generates poster variants from that image and replaces the previous
poster variants after the job succeeds. The selected source image remains a
normal library item; the generated poster files belong to the video and are
removed with it. `POST /api/media/{id}/regenerate-thumbnail` instead creates a
poster from a randomly chosen position in the video. Both operations run as
background jobs and cannot run while the video is otherwise being processed.

### Upload status

```http
GET /api/upload?file_name=image.jpg&size=4746903&batch_id=<unique-id>
```

Access: `admin`, `author`.

```json
{
    "received_ranges": [[0, 1048576]],
    "complete": false
}
```

Ranges are byte intervals in the form `[start, end]`. The client can use them
to resume an interrupted upload.

### Upload chunk

```http
POST /api/upload
Content-Type: multipart/form-data
```

Access: `admin`, `author`. Multipart fields:

| Field      | Type    | Description                                     |
| ---------- | ------- | ----------------------------------------------- |
| `fileName` | text    | Original filename                               |
| `start`    | integer | Inclusive start offset                          |
| `end`      | integer | Exclusive end offset                            |
| `size`     | integer | Total file size                                 |
| `chunk`    | binary  | Chunk data; its length must equal `end - start` |
| `batch_id` | text    | Stable ID that is unique for the upload         |

The server configuration limits file size, chunk size, and concurrent uploads.
The backend derives the file type from the filename, and it must be present in
the server-side MIME allowlist. Video filenames are normalized to lowercase
ASCII using only letters, numbers, `-`, `_`, and `.`; the original stem is kept
as alternative text. After the last chunk, the media record is created
synchronously. Image and video variants are generated in the background and
report their status through SSE. Public content responses include video
variants only after processing has completed.

SVG files are accepted as `image/svg+xml` and can be selected for image node
blocks. They are kept in their original vector form; no raster dimensions or
generated image variants are created for SVG files.

## Node templates

| Method   | Path                               | Access            |
| -------- | ---------------------------------- | ----------------- |
| `GET`    | `/api/content/node/templates`      | `admin`, `author` |
| `POST`   | `/api/content/node/templates`      | `admin`           |
| `PUT`    | `/api/content/node/templates/{id}` | `admin`           |
| `DELETE` | `/api/content/node/templates/{id}` | `admin`           |

```json
{
    "name": "quote",
    "data": {
        "author": "",
        "source": ""
    },
    "schema": [
        { "key": "author", "kind": "string", "default": "" },
        { "key": "source", "kind": "string", "default": "" },
        { "key": "featured", "kind": "boolean", "default": false }
    ]
}
```

`schema` defines the fields rendered by the admin UI and validates nodes that
reference the template through `template_id`. Supported kinds are `string`,
`text`, `boolean`, `number`, and `json`. The backend applies missing defaults
when a templated node is saved and rejects values with a different type for a
defined field. Extra fields remain supported for forward compatibility and are
rendered as inferred fields in the admin UI. Nodes without `template_id` remain
free-form for backwards compatibility.

## Users and roles

| Method   | Path                  | Access                                       |
| -------- | --------------------- | -------------------------------------------- |
| `GET`    | `/api/auth-role`      | `admin`                                      |
| `GET`    | `/api/auth-user`      | `admin`; own profile for authenticated users |
| `POST`   | `/api/auth-user`      | `admin`                                      |
| `PUT`    | `/api/auth-user/{id}` | `admin`                                      |
| `DELETE` | `/api/auth-user/{id}` | `admin`                                      |

Administrators can additionally filter users with `search`, `last_login`,
`created_after`, and `created_before`. Regardless of query parameters,
`author`, `user`, and custom roles receive only their own profile with the
fields `email`, `first_name`, `last_name`, and `username`.

User body:

```json
{
    "email": "ada@example.org",
    "username": "ada",
    "first_name": "Ada",
    "last_name": "Lovelace",
    "password": "secret",
    "role_id": 2
}
```

Passwords are hashed with Argon2 before storage and are never returned by GET
requests.

## Configuration

| Method | Path                          | Access              |
| ------ | ----------------------------- | ------------------- |
| `GET`  | `/api/configuration`          | `admin`             |
| `PUT`  | `/api/configuration`          | `admin`             |
| `GET`  | `/api/configuration/branding` | public              |
| `GET`  | `/api/configuration/cms`      | authenticated users |
| `PUT`  | `/api/configuration/cms`      | `admin`             |

PUT always updates the single configuration record with ID `1` and accepts a
partial JSON object:

```json
{
    "output_type": "ast",
    "mail_smtp": "smtp.example.org",
    "mail_port": 587,
    "mail_user": "cms@example.org",
    "mail_password": "secret",
    "mail_starttls": true,
    "notification_emails": ["editor@example.org"],
    "image_extensions": ["webp", "jpg"],
    "image_resolutions": [480, 960, 1440]
}
```

Allowed fields are `jwt_secret`, `output_type`, `mail_smtp`, `mail_port`,
`mail_user`, `mail_password`, `mail_starttls`, `notification_emails`,
`image_extensions`, and `image_resolutions`. GET responses never include
`jwt_secret` or `mail_password`. The backend reloads its runtime configuration
immediately after a successful update.

Animated GIF uploads retain their original file. When `webp` is included in
`image_extensions`, their responsive variants are encoded as animated WebP;
the original GIF remains the HTML fallback. Other configured image formats are
not generated for animated GIFs because they would discard the animation.
Versions before 0.20 generated static variants for animated GIFs. Reprocess
affected GIFs after upgrading to replace those existing variant files.

The CMS configuration is stored separately and PUT expects the complete
object. `logo_media_id` must reference an uploaded image (including SVG):

```json
{
    "frontend_name": "Example CMS",
    "logo_media_id": 42,
    "admin_language": "de",
    "entry_default_status": "published",
    "entry_hidden_fields": ["author", "category", "tags"],
    "hidden_menu_items": ["authors", "content:note"],
    "disabled_features": ["comments"]
}
```

`hidden_menu_items` only changes the admin navigation. Stable IDs include
`authors`, `categories`, `media`, and `content:<content-type-slug>`. Disabling
`comments` through `disabled_features` also makes every `/api/comments` route
return `404 Not Found`.

`admin_language` may be a supported lowercase language code or `null`; the
current admin frontend offers `de` and `en`. A fixed language applies to the
login and complete admin interface and hides the user-facing language selector.
With `null`, each browser can retain its own language selection. The storage
format permits adding further translations without a database migration.

`entry_default_status` configures new entries globally. `entry_hidden_fields`
can contain `title`, `slug`, `author`, `tags`, `category`, `start_time`,
`end_time`, `status`, and `delete`. Content types can override the default
status and add further hidden editor fields; global hidden fields remain hidden.

The public branding endpoint exposes only presentation data needed before
login. It does not expose the media ID or feature settings:

```json
{
    "frontend_name": "Example CMS",
    "logo_url": "/uploads/2026/08/logo.svg",
    "logo_alt": "Example logo",
    "admin_language": "de"
}
```

## Contact form and mail targets

### Public contact form

```http
POST /api/contact/target/{target-name}
```

```json
{
    "email": "ada@example.org",
    "name": "Ada",
    "subject": "Question",
    "text": "Message"
}
```

The path parameter is the unique name of a configured mail target. The backend
validates the email address and checks the text for spam. `name` is limited to
160 characters, `subject` to 255 characters, and `text` to 20,000 characters.

### Managing mail targets

| Method   | Path                        | Access            |
| -------- | --------------------------- | ----------------- |
| `GET`    | `/api/contact/targets`      | `admin`, `author` |
| `POST`   | `/api/contact/targets`      | `admin`           |
| `PUT`    | `/api/contact/targets/{id}` | `admin`           |
| `DELETE` | `/api/contact/targets/{id}` | `admin`           |

```json
{
    "name": "contact",
    "subject": "Contact request",
    "recipients": ["team@example.org"],
    "allow_html": false,
    "allow_dynamic_recipient": false
}
```

`allow_dynamic_recipient` is disabled by default. When enabled, a trusted Wasm plugin may replace the
fixed recipients with exactly one validated address for an individual message. The public contact endpoint
continues to deliver only to the fixed recipients.

## Plugins

Enabled Wasmtime plugins and their optional admin-panel metadata are listed at:

```http
GET /api/p
Authorization: Bearer <access-token>
```

This endpoint is available to authenticated users. Admin metadata is omitted when the current role is not
listed in the plugin admin component's `access` declaration. Individual menu entries are also filtered by
their optional `access` declarations:

```json
[
    {
        "id": "example",
        "version": "0.1.0",
        "admin": {
            "entry": "admin/index.js",
            "element": "nur-cms-example",
            "access": "admin,author",
            "styles": ["admin.css"],
            "menu": [
                {
                    "label": "Items",
                    "labels": { "de": "Einträge", "en": "Items" },
                    "path": "/admin/p/example/items",
                    "icon": "bi-puzzle",
                    "access": "admin,author"
                }
            ]
        }
    }
]
```

Plugin-defined endpoints normally live below `/api/p/{plugin-id}`. Their methods, request
and response formats, and access roles are declared by the individual plugin. A route can be
public, restricted to one role such as `author`, or shared by multiple roles such as
`admin,author`. Explicit non-reserved root routes may also be enabled by the server administrator.

Plugins with declared storage directories can additionally use CMS-managed file routes. Directory
roles from the manifest authorize the authenticated routes:

```text
POST   /api/p/{plugin}/files/{directory}?filename={filename}
GET    /api/p/{plugin}/files/{directory}/download?path={stored-path}
DELETE /api/p/{plugin}/files/{directory}?path={stored-path}
```

A plugin may issue a bearer-style, one-time upload URL for a directory configured with
`upload = "link"`. That public URL accepts a resumable status request and multipart chunks:

```text
GET  /api/p/{plugin}/files/upload/{token}?file_name={filename}&size={bytes}&batch_id={id}
POST /api/p/{plugin}/files/upload/{token}
```

The POST fields and response format are documented under [Plugin storage](plugins.md#browser-uploads-and-one-time-links).
The token is consumed only when the complete file has been finalized. A one-time private download
URL uses `GET /api/p/{plugin}/files/download/{token}`.

See [Plugins](plugins.md) for the manifest, runtime, security, and migration model.

## Server-Sent Events

SSE access uses two steps. First, an authenticated user requests a short-lived
UUID:

```http
POST /sse/generate-uuid
Authorization: Bearer <access-token>
```

The permitted roles are `admin`, `author`, `user`, and custom roles.

```json
{
    "uuid": "550e8400-e29b-41d4-a716-446655440000"
}
```

The event connection must then be opened from the same client IP:

```http
GET /sse?uuid=550e8400-e29b-41d4-a716-446655440000
Accept: text/event-stream
```

The UUID is bound to the client IP and, where applicable, the user ID. It
cannot be reused arbitrarily. The backend sends a `ping` event immediately
after establishing the connection. Further events contain JSON-serialized
status and error messages, such as upload and image-variant updates. Events
associated with a specific media record include its `media_id` so clients can
correlate concurrent background jobs:

```json
{
    "variance": "success",
    "text": "Video thumbnail done: clip.mp4",
    "media_id": 42
}
```

## Rate limits

The default configuration applies a global limit of ten requests per second.
The following routes have stricter limits:

- `/auth/*`: three requests per minute
- `POST /api/comments`: one request every three minutes
- `/api/contact/target/*`: one request every three minutes

Limits are applied using the resolved client IP. When running behind a reverse
proxy, its networks must be configured in `TRUSTED_PROXY_CIDRS` before the
backend will trust forwarded client-IP headers.

## HLS subtitles

Admins and authors can manage WebVTT subtitle tracks after an HLS video has
finished processing. Requests use the usual Bearer authentication.

- `GET /api/media/{id}/subtitles` returns an array of `{ id, language, label,
  is_default }`. The original WebVTT text is not included.
- `POST /api/media/{id}/subtitles` adds a track or replaces the track with the
  same normalized language tag. The JSON body contains `language` (for example
  `de-DE`), `label` (for example `Deutsch`), `is_default`, and `webvtt` (the full
  UTF-8 WebVTT text). It returns the updated track list.
- `DELETE /api/media/{id}/subtitles/{track-id}` removes a track belonging to that
  video and returns the updated list. A missing track returns `404`.

WebVTT uploads are limited to 512 KiB and must contain ordered cues with valid
start and end timestamps. There may be up to 32 tracks per video, with distinct
language tags and display names and at most one default track. Processing must
be completed; active processing jobs prevent subtitle changes (`409`). Videos
without HLS output cannot accept these uploads (`400`). Other roles are denied
access (`403`). Invalid language tags, labels, or WebVTT content return `400`.

The server creates a subtitle media playlist referencing one complete WebVTT
file, generates its timestamp map from the encoded video, and links the subtitle
group from every video variant in `master.m3u8`. Existing audio and codec
attributes are preserved. Externally managed subtitle groups are rejected rather
than overwritten.

Before replacing a master playlist, the server saves its exact previous contents
as `master.m3u8.<uuid>.bak` in the same HLS directory. A failed backup prevents
replacement. Subtitle changes and a durable publication intent commit together
before the new master is published using an atomic rename. A session advisory
lock remains held across the commit and publication. An uncertain commit never
triggers restoration of an older master. If the process stops before publication
or before clearing the intent, startup or the next subtitle request, media rename,
media deletion, or HLS regeneration completes the committed publication under the
same media lock. Repeated recovery does not create duplicate backups or overwrite
an unrelated, newer master. A publication error after the commit leaves the saved
change pending for recovery. Recovery errors for individual media are logged without
aborting startup; their publication intents remain available for retry. Older backups and their subtitle files are retained. Removing a track removes it from the active master but keeps
historical files for those backups. Media deletion removes the entire HLS
directory, including backups.

Original subtitle text is stored with the video and included in subsequent HLS
processing. Reprocessing retains master backups and old subtitle revisions and
creates new subtitle files for the new video timeline. Backups are playlist
snapshots, not copies of the video segments before reprocessing. If the previous
HLS directory or master is missing, regeneration proceeds from the source video
and stored subtitles; only existing historical files are backed up.
