import { nextTick } from 'vue'
import { defineStore } from 'pinia'
import { errMsg } from '@/utils/error'
import { authFetch } from '@/composables/authFetch'
import type { PluginMetadata } from '@/types/plugins'
import type { MediaProgress } from '@/types/sse.d'

let cmsConfigurationRequest: Promise<CmsConfiguration> | null = null
let brandingRequest: Promise<BrandingConfiguration> | null = null
let pluginRequest: Promise<PluginMetadata[]> | null = null
let pluginRequestGeneration = 0

export const useIndex = defineStore('index', {
    state: () => ({
        darkMode: false,
        msgList: [] as alertMessage[],
        contentType: { 'content-type': 'application/json;charset=UTF-8' },
        preview: false,
        limit: Number(localStorage.getItem('limit') ?? 10),
        limits: [10, 25, 50, 100],
        offset: 0,
        total: 0,
        ordering: 'id',
        next: null as null | string,
        previous: null as null | string,
        allRows: [
            { check: true, active: true, up: true, name: 'ID', field: 'id' },
            { check: false, active: false, up: false, name: 'Title', field: 'title' },
            { check: false, active: false, up: false, name: 'Slug', field: 'slug' },
            { check: false, active: false, up: false, name: 'Status', field: 'status' },
            { check: false, active: false, up: false, name: 'Author', field: 'author.first_name,author.last_name' },
            { check: false, active: false, up: false, name: 'Language', field: 'locale_id' },
            { check: false, active: false, up: false, name: 'Start Time', field: 'start_time' },
            { check: false, active: false, up: false, name: 'End Time', field: 'end_time' },
            { check: false, active: false, up: false, name: 'Created At', field: 'created_at' },
            { check: false, active: false, up: false, name: 'Updated At', field: 'updated_at' },
            { check: false, active: false, up: false, name: 'Group ID', field: 'group_id' },
        ] as TableRow[],
        visibleRows: [
            { active: true, up: true, name: 'ID', field: 'id' },
            { active: false, up: false, name: 'Title', field: 'title' },
            { active: false, up: false, name: 'Status', field: 'status' },
            { active: false, up: false, name: 'Created At', field: 'created_at' },
            { active: false, up: false, name: 'Language', field: 'locale_id' },
            { active: false, up: false, name: 'Group ID', field: 'group_id' },
        ] as TableRow[],
        responsiveHiddenFields: [] as string[],
        suffix: 'content/entries',
        search: '',
        tableCols: [] as Content[],
        authors: [] as ContentAuthor[],
        locales: [] as Locale[],
        locale: 'en',
        types: [] as ContentTypeExt[],
        type: {} as ContentTypeExt,
        routeType: '',
        progress: 0,
        progressShow: false,
        mediaProgress: {} as Record<number, MediaProgress>,
        randomKey: 'aHcyWqp',
        loaded: false,
        selectAll: false,
        isLoaded: false,
        cmsConfiguration: {
            frontend_name: 'NUR CMS',
            logo_media_id: null,
            admin_language: null,
            entry_default_status: 'draft',
            entry_hidden_fields: [],
            hidden_menu_items: [],
            disabled_features: [],
        } as CmsConfiguration,
        cmsConfigurationLoaded: false,
        branding: {
            frontend_name: 'NUR CMS',
            logo_url: null,
            logo_mime_type: null,
            logo_alt: null,
            admin_language: null,
            password_reset_enabled: false,
        } as BrandingConfiguration,
        brandingLoaded: false,
        plugins: [] as PluginMetadata[],
        pluginsLoaded: false,
    }),

    getters: {},
    actions: {
        setMediaProgress(mediaId: number, progress: MediaProgress) {
            this.mediaProgress[mediaId] = progress
        },

        clearMediaProgress(mediaId: number) {
            delete this.mediaProgress[mediaId]
        },

        msgAlert(variance: string, text: string) {
            const seconds = variance === 'error' ? 6 : variance === 'warning' ? 5 : 3
            const msg = { text, variance, seconds }

            this.msgList.push(msg)

            setTimeout(() => {
                const index = this.msgList.indexOf(msg)
                if (index >= 0) {
                    this.msgList.splice(index, 1)
                }
            }, seconds * 1000)
        },

        isMenuVisible(id: string) {
            return !this.cmsConfiguration.hidden_menu_items.includes(id)
        },

        isFeatureEnabled(feature: string) {
            return !this.cmsConfiguration.disabled_features.includes(feature)
        },

        async selectCmsConfiguration() {
            if (this.cmsConfigurationLoaded) return
            if (cmsConfigurationRequest) {
                try {
                    this.cmsConfiguration = await cmsConfigurationRequest
                    this.cmsConfigurationLoaded = true
                } catch {
                    // The initiating request reports the error and leaves retries enabled.
                }
                return
            }

            cmsConfigurationRequest = authFetch<CmsConfiguration>('/api/configuration/cms')
            try {
                this.cmsConfiguration = await cmsConfigurationRequest
                this.cmsConfigurationLoaded = true
            } catch (error) {
                this.msgAlert('error', error instanceof Error ? error.message : String(error))
            } finally {
                cmsConfigurationRequest = null
            }
        },

        async selectBranding(force = false) {
            if (this.brandingLoaded && !force) return
            if (brandingRequest) {
                try {
                    this.branding = await brandingRequest
                    this.brandingLoaded = true
                } catch {
                    // The initiating request handles the error.
                }
                if (!force) return
            }

            brandingRequest = (async () => {
                const response = await fetch('/api/configuration/branding')
                if (!response.ok) {
                    throw new Error(await errMsg(response))
                }
                return (await response.json()) as BrandingConfiguration
            })()
            try {
                this.branding = await brandingRequest
                this.brandingLoaded = true
            } catch (error) {
                if (force) {
                    this.msgAlert('error', error instanceof Error ? error.message : String(error))
                }
            } finally {
                brandingRequest = null
            }
        },

        async selectPlugins() {
            if (this.pluginsLoaded) return
            const generation = pluginRequestGeneration
            if (pluginRequest) {
                try {
                    const plugins = await pluginRequest
                    if (generation === pluginRequestGeneration) {
                        this.plugins = plugins
                        this.pluginsLoaded = true
                    }
                } catch {
                    // The initiating request reports the error and leaves retries enabled.
                }
                return
            }

            const request = authFetch<PluginMetadata[]>('/api/p')
            pluginRequest = request
            try {
                const plugins = await request
                if (generation === pluginRequestGeneration) {
                    this.plugins = plugins
                    this.pluginsLoaded = true
                }
            } catch (error) {
                this.msgAlert('error', error instanceof Error ? error.message : String(error))
            } finally {
                if (pluginRequest === request) pluginRequest = null
            }
        },

        resetPlugins() {
            pluginRequestGeneration += 1
            pluginRequest = null
            this.plugins = []
            this.pluginsLoaded = false
        },

        async selectAuthors() {
            await fetch('/api/content/authors?fields=id,first_name,last_name,slug&limit=200')
                .then(async (resp) => {
                    if (resp.status >= 400) {
                        const msg = await errMsg(resp)
                        throw new Error(msg)
                    }
                    return resp.json()
                })
                .then((response: RespondObj) => {
                    if (response.results?.length > 0) {
                        this.authors = response.results
                    }
                })
                .catch((e) => {
                    this.msgAlert('error', e)
                })
        },

        async selectLocales() {
            await fetch('/api/locales')
                .then(async (resp) => {
                    if (resp.status >= 400) {
                        const msg = await errMsg(resp)
                        throw new Error(msg)
                    }
                    return resp.json()
                })
                .then((response: RespondObj) => {
                    if (response.results?.length > 0) {
                        this.locales = response.results
                    }
                })
                .catch((e) => {
                    this.msgAlert('error', e)
                })
        },

        async selectTypes() {
            await fetch('/api/content/types?ordering=order_index,id')
                .then(async (resp) => {
                    if (resp.status >= 400) {
                        const msg = await errMsg(resp)
                        throw new Error(msg)
                    }
                    return resp.json()
                })
                .then((response: RespondObj) => {
                    if (response.results?.length > 0) {
                        this.types = response.results.map((t: ContentTypeExt) => {
                            switch (t.slug) {
                                case 'article':
                                    t.icon = 'bi-card-list'
                                    break
                                case 'collection':
                                    t.icon = 'bi-collection'
                                    break
                                case 'data':
                                    t.icon = 'bi-collection'
                                    break
                                case 'page':
                                    t.icon = 'bi-card-heading'
                                    break
                                default:
                                    if (t.use_meta) {
                                        t.icon = 'bi-calendar-event'
                                    } else {
                                        t.icon = 'bi-card-text'
                                    }
                            }
                            return t
                        })

                        this.loaded = true
                    }
                })
                .catch((e) => {
                    this.msgAlert('error', e)
                })
        },

        saveTableState() {
            localStorage.setItem(`visibleFields:${this.routeType}`, JSON.stringify(this.visibleRows))
        },

        initContent(suffix: string, fromStorage = true) {
            this.suffix = suffix
            const visibleFields = localStorage.getItem(`visibleFields:${this.routeType}`)

            if (fromStorage && visibleFields) {
                this.visibleRows = JSON.parse(visibleFields)
            }

            const visibleSet = new Set(this.visibleRows.map((r: any) => r.field))
            for (const r of this.allRows) {
                r.check = visibleSet.has(r.field)
            }

            for (const row of this.visibleRows) {
                if (row.active && row.up) {
                    this.ordering = row.field
                } else if (row.active && !row.up) {
                    this.ordering = `-${row.field}`
                }
            }
        },

        activeFields() {
            const existingRows = new Map(this.visibleRows.map((row) => [row.field, row]))

            this.visibleRows = this.allRows
                .filter((r) => r.check)
                .map((r) => {
                    const existingRow = existingRows.get(r.field)

                    return {
                        active: existingRow?.active ?? r.active,
                        up: existingRow?.up ?? r.up,
                        name: r.name,
                        field: r.field,
                    }
                })

            this.saveTableState()
            this.contentSelect()
        },

        setItemLimit() {
            localStorage.setItem('limit', this.limit.toString())
            this.contentSelect()
        },

        async searchItem() {
            nextTick(async () => {
                await this.contentSelect()
            })
        },

        async contentSelect(u: string | null = null) {
            const fields = this.visibleRows
                .map((r: any) => r.field)
                .map((field: string) => {
                    if (field === 'start_time' || field === 'end_time') {
                        return 'meta'
                    }
                    return field
                })
                .filter((field: string, index: number, arr: string[]) => arr.indexOf(field) === index)
                .join(',')

            let type = ''
            let offsetVar = ''

            if (this.suffix === 'content/entries') {
                type = `type_slug=${this.routeType}&`
            }

            if (this.offset > 0) {
                offsetVar = `&offset=${this.offset}`
            }

            let url = u
                ? u
                : `/api/${this.suffix}?${type}grouped=true&locale=${this.locale}&fields=${fields},group_members&limit=${this.limit}${offsetVar}&ordering=${this.ordering}`

            if (this.search) {
                url = `${url}&search=${this.search}`
            }

            await authFetch<RespondObj>(url)
                .then((response: RespondObj) => {
                    if (response.results?.length > 0) {
                        this.next = response.next
                        this.previous = response.previous
                        this.total = response.count
                        this.tableCols = response.results.map((o: any) => ({ check: false, ...o }))
                    } else {
                        this.tableCols = []
                    }
                })
                .catch((e) => {
                    this.msgAlert('error', e)
                })
        },

        async updateStatus(status: string, updateGroup: boolean = false) {
            for (const item of this.tableCols) {
                if (item.check) {
                    let ids = [item.id!]
                    if (updateGroup) {
                        ids = item.group_members?.map((i) => i.id) ?? [item.id!]
                    }

                    for (const id of ids) {
                        await authFetch(`/api/${this.suffix}/${id}`, {
                            method: 'PUT',
                            headers: this.contentType,
                            body: JSON.stringify({ status }),
                        })
                            .then(() => {
                                this.msgAlert('success', `Update: ${item.title ?? id}`)
                            })
                            .catch((e) => {
                                this.msgAlert('error', e)
                            })
                    }
                }
            }

            await this.contentSelect()
        },

        async contentDelete(deleteGroup: boolean = false) {
            for (const item of this.tableCols) {
                if (item.check) {
                    let ids = [item.id!]
                    if (deleteGroup) {
                        ids = item.group_members?.map((i) => i.id) ?? [item.id!]
                    }

                    for (const id of ids) {
                        await authFetch(`/api/${this.suffix}/${id}`, {
                            method: 'DELETE',
                        })
                            .then(() => {
                                this.msgAlert('success', `Deleted: ${item.title ?? id}`)
                            })
                            .catch((e) => {
                                this.msgAlert('error', e)
                            })
                    }
                }
            }

            await this.contentSelect()
            this.selectAll = false
        },
    },
})
