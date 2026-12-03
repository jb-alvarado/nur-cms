<script setup lang="ts">
import { computed, ref } from 'vue'
import { useHead } from '@unhead/vue'
import { useI18n } from 'vue-i18n'
import { useRoute } from 'vue-router'

import { useAuth } from '@/stores/auth'

const { t } = useI18n()
const route = useRoute()
const auth = useAuth()
const confirming = route.name === 'reset-password'
const token = route.hash.slice(1)
const validLink = /^[a-f0-9]{64}$/.test(token)
const login = ref('')
const password = ref('')
const confirmation = ref('')
const busy = ref(false)
const complete = ref(false)
const error = ref('')
const title = computed(() => t(confirming ? 'passwordReset.title' : 'passwordReset.forgot'))
useHead({ title })

async function submit() {
    if (busy.value || complete.value) return
    error.value = ''
    if (confirming) {
        if (password.value !== confirmation.value) {
            error.value = 'user.mismatch'
            return
        }
        const bytes = new TextEncoder().encode(password.value).length
        if (bytes < 1 || bytes > 1024) {
            error.value = 'passwordReset.passwordLength'
            return
        }
    }

    busy.value = true
    try {
        const sessionId = auth.id
        const accessToken = confirming ? auth.jwtToken : ''
        const body = JSON.stringify(confirming ? { token, password: password.value } : { login: login.value.trim() })
        const post = (bearer = '') => {
            const headers = new Headers({ 'Content-Type': 'application/json' })
            if (bearer) headers.set('Authorization', `Bearer ${bearer}`)
            return fetch(confirming ? '/auth/reset-password' : '/auth/forgot-password', {
                method: 'POST',
                headers,
                body,
            })
        }
        let response = await post(accessToken)
        if (response.status === 401 && accessToken) {
            response = await post()
        }
        if (response.ok) {
            if (confirming) {
                if (response.headers.get('x-password-reset-sign-out') === '1' && auth.id === sessionId) {
                    auth.removeToken()
                }
                password.value = ''
                confirmation.value = ''
                window.history.replaceState(window.history.state, '', window.location.pathname)
            }
            complete.value = true
        } else if (response.status === 429) {
            error.value = 'passwordReset.rateLimited'
        } else if (confirming && response.status === 400) {
            error.value = 'passwordReset.invalidLink'
        } else {
            error.value = 'passwordReset.unavailable'
        }
    } catch {
        error.value = 'passwordReset.unavailable'
    } finally {
        busy.value = false
    }
}
</script>

<template>
    <div class="min-h-dvh grid place-items-center px-4 py-8">
        <section class="w-full max-w-sm space-y-4">
            <h1 class="text-2xl font-bold">{{ title }}</h1>
            <p v-if="complete" class="alert alert-success" role="status">
                {{ $t(confirming ? 'passwordReset.updated' : 'passwordReset.sent') }}
            </p>
            <p v-else-if="confirming && !validLink" class="alert alert-error" role="alert">
                {{ $t('passwordReset.invalidLink') }}
            </p>
            <form v-else @submit.prevent="submit">
                <fieldset class="fieldset gap-3" :disabled="busy">
                    <template v-if="confirming">
                        <label for="reset-password">{{ $t('user.newPass') }}</label>
                        <input
                            id="reset-password"
                            v-model="password"
                            type="password"
                            autocomplete="new-password"
                            class="input w-full"
                            required
                        />
                        <label for="reset-confirmation">{{ $t('user.confirmPass') }}</label>
                        <input
                            id="reset-confirmation"
                            v-model="confirmation"
                            type="password"
                            autocomplete="new-password"
                            class="input w-full"
                            required
                        />
                    </template>
                    <template v-else>
                        <label for="reset-login">{{ $t('user.name') }} / {{ $t('user.mail') }}</label>
                        <input
                            id="reset-login"
                            v-model="login"
                            type="text"
                            autocomplete="username"
                            class="input w-full"
                            maxlength="255"
                            required
                        />
                    </template>
                    <p v-if="error" class="alert alert-error" role="alert">{{ $t(error) }}</p>
                    <button class="btn btn-accent" type="submit">
                        {{ $t(confirming ? 'passwordReset.title' : 'passwordReset.send') }}
                    </button>
                </fieldset>
            </form>
            <RouterLink :to="{ name: 'login' }" class="link">{{ $t('passwordReset.back') }}</RouterLink>
        </section>
    </div>
</template>
