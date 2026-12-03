<script setup lang="ts">
import { ref, onMounted } from 'vue'
import { useI18n } from 'vue-i18n'
import { useHead } from '@unhead/vue'
import { locales } from '@/i18n'
import { useRouter } from 'vue-router'
import { useAuth } from '@/stores/auth'
import { useIndex } from '@/stores/index'

const { locale, t } = useI18n()
const router = useRouter()
const auth = useAuth()
const store = useIndex()

const selectedLang = ref()
const formError = ref('')
const showLoginError = ref(false)
const formPassword = ref('')
const disabled = ref(false)

onMounted(() => {
    selectedLang.value = locales.find((loc: any) => loc.code === locale.value)
})

useHead({
    title: t('button.login'),
})

async function login() {
    disabled.value = true

    try {
        const status = await auth.obtainVerificationCode(formPassword.value)

        if (status === 401 || status === 400 || status === 403) {
            formError.value = t('alert.wrongLogin')
            showLoginError.value = true

            setTimeout(() => {
                showLoginError.value = false
                formError.value = ''
            }, 3000)
        }

        // If backend returns tokens directly (2FA disabled), continue to home.
        if (status === 200 && auth.isLogin) {
            await auth.selectAuthUser()
            await router.push({ name: 'home' })
        }

        // If no token yet (2FA enabled), continue with verification code flow.
        if (status === 200 && !auth.isLogin) {
            store.msgAlert('success', t('alert.verificationSent'))
            await router.push({ name: 'verification' })
        }

        formPassword.value = ''
        disabled.value = false
    } catch (e) {
        disabled.value = false
        formError.value = e as string
        showLoginError.value = true

        setTimeout(() => {
            showLoginError.value = false
            formError.value = ''
        }, 3000)
    }
}
</script>

<template>
    <div class="h-dvh w-full flex justify-center items-center">
        <div class="w-96 min-w-full flex flex-col justify-center items-center px-4">
            <img
                v-if="store.branding.logo_url"
                :src="store.branding.logo_url"
                :alt="store.branding.logo_alt ?? store.branding.frontend_name"
                class="mb-5 size-32 object-contain"
            />
            <h1 class="text-center text-6xl xs:text-8xl">{{ store.branding.frontend_name }}</h1>

            <form class="mt-10" @submit.prevent="login">
                <input
                    v-model="auth.username"
                    type="text"
                    name="username"
                    :placeholder="`${$t('user.name')} / ${$t('user.mail')}`"
                    class="input w-full focus:border-base-content/30 focus:outline-base-content/30"
                    required
                />

                <input
                    v-model="formPassword"
                    type="password"
                    name="password"
                    :placeholder="$t('user.password')"
                    class="input w-full mt-5 focus:border-base-content/30 focus:outline-base-content/30"
                    required
                />

                <div class="w-full mt-4 grid grid-flow-row-dense grid-cols-12 grid-rows-1 gap-2">
                    <div class="col-span-3">
                        <button type="submit" class="btn btn-accent" :disabled="disabled">
                            {{ $t('button.login') }}
                        </button>
                    </div>
                    <div class="col-span-12 sm:col-span-9">
                        <div
                            v-if="showLoginError"
                            role="alert"
                            class="alert alert-error w-auto rounded-sm z-2 h-12 p-[0.7rem]"
                        >
                            <i class="bi bi-exclamation-triangle-fill"></i>
                            <span>{{ formError }}</span>
                        </div>
                    </div>
                </div>
            </form>
            <RouterLink
                v-if="store.branding.password_reset_enabled"
                :to="{ name: 'forgot-password' }"
                class="link mt-4"
            >
                {{ $t('passwordReset.forgot') }}
            </RouterLink>
        </div>
    </div>
</template>
