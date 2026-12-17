<script setup>
import { onMounted, ref } from 'vue'
import { ShieldCheck } from 'lucide-vue-next'
import App from './App.vue'
import Card from '@/components/ui/Card.vue'
import Input from '@/components/ui/Input.vue'
import Button from '@/components/ui/Button.vue'

const checked = ref(false)
const authed = ref(false)
const token = ref('')
const error = ref('')
const loading = ref(false)

async function check() {
  try {
    const response = await fetch('/api/status')
    if (response.ok) {
      authed.value = true
    } else if (response.status !== 401) {
      error.value = `HTTP ${response.status}`
    }
  } catch {
    error.value = 'Нет связи с роутером'
  } finally {
    checked.value = true
  }
}

async function login() {
  loading.value = true
  error.value = ''
  try {
    const response = await fetch('/api/router/login', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-WPC': '1' },
      body: JSON.stringify({ token: token.value.trim() }),
    })
    const data = await response.json().catch(() => ({}))
    if (!response.ok) throw new Error(data.error || `HTTP ${response.status}`)
    authed.value = true
  } catch (e) {
    error.value = e.message || 'Ошибка входа'
  } finally {
    loading.value = false
  }
}

onMounted(async () => {
  await check()
  if (!authed.value) {
    const params = new URLSearchParams(window.location.search)
    const queryToken = params.get('token')
    if (queryToken) {
      token.value = queryToken
      await login()
      if (authed.value) {
        params.delete('token')
        const query = params.toString()
        window.history.replaceState({}, '', `${window.location.pathname}${query ? `?${query}` : ''}`)
      }
    }
  }
})
</script>

<template>
  <App v-if="authed" />
  <div v-else class="flex min-h-screen items-center justify-center bg-muted/30 p-4">
    <Card title="Wireproxy Router" description="Введите токен панели из файла panel-token на роутере">
      <div v-if="!checked" class="text-sm text-muted-foreground">Проверяю сессию…</div>
      <form v-else class="w-80 space-y-4" @submit.prevent="login">
        <div class="flex h-11 w-11 items-center justify-center rounded-xl bg-primary text-primary-foreground">
          <ShieldCheck class="h-5 w-5" />
        </div>
        <div class="space-y-2">
          <label class="text-sm font-medium" for="router-token">Токен панели</label>
          <Input
            id="router-token"
            v-model="token"
            type="password"
            autocomplete="current-password"
            placeholder="panel-token"
            autofocus
          />
        </div>
        <p v-if="error" class="text-sm text-destructive">{{ error }}</p>
        <Button class="w-full" type="submit" :loading="loading">Войти</Button>
      </form>
    </Card>
  </div>
</template>
