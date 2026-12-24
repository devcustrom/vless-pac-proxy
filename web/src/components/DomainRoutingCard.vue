<script setup>
import { computed, ref } from 'vue'
import { Activity, ListFilter, Pin, Plus, Server, Trash2 } from 'lucide-vue-next'
import { api, notify, post } from '@/lib/store'
import { useActionMutation, useXrayConfigsQuery } from '@/lib/queries'
import Card from '@/components/ui/Card.vue'
import Badge from '@/components/ui/Badge.vue'
import Button from '@/components/ui/Button.vue'
import Dialog from '@/components/ui/Dialog.vue'
import DomainAddForm from '@/components/DomainAddForm.vue'
import DomainXrayProfileDialog from '@/components/DomainXrayProfileDialog.vue'

const props = defineProps({ s: { type: Object, required: true } })

const addAction = useActionMutation(
  ({ domain, direct }) =>
    post('/api/extra', { action: direct ? 'direct-add' : 'add', domain }),
  [['status']],
)
const removeAction = useActionMutation(
  ({ domain, direct }) =>
    post('/api/extra', { action: direct ? 'direct-remove' : 'remove', domain }),
  [['status']],
)
const checkAction = useActionMutation(
  (domain) => api('/api/routes/check', domain ? { domain } : {}),
  [['status']],
)
const profileAction = useActionMutation(
  ({ domain, slug }) =>
    post('/api/xray/domain-profiles', {
      action: slug ? 'set' : 'remove',
      domain,
      ...(slug ? { slug } : {}),
    }),
  [['status'], ['xray-configs'], ['domain-profiles']],
)
const xrayQuery = useXrayConfigsQuery()

const addOpen = ref(false)
const addDirect = ref(false)
const checking = ref('')
const removing = ref('')
const pinning = ref('')
const profileOpen = ref(false)
const profileDomain = ref('')

const autoDomains = computed(() => props.s.extra || [])
const directDomains = computed(() => props.s.directDomains || [])
const routes = computed(() => props.s.autoRoutes || {})
const vpnOnly = computed(() => new Set(props.s.vpnOnly || []))
const dpiSet = computed(() => new Set(props.s.dpiDomains || []))
const states = computed(() => props.s.domainStates || {})
const pins = computed(() => props.s.domainXrayProfiles || {})
const xrayConfigs = computed(() => xrayQuery.data.value?.configs || [])
const editingProbe = ref('')
const probeDraft = ref({ probeUrl: '', probeExpect: '' })
const stateBusy = ref('')

function isVpnOnly(domain) {
  return vpnOnly.value.has(domain)
}

function isDpiOnly(domain) {
  return dpiSet.value.has(domain)
}

function stateFor(domain) {
  let current = String(domain || '').toLowerCase()
  const map = states.value
  while (current) {
    if (map[current]) return map[current]
    const dot = current.indexOf('.')
    if (dot < 0) break
    current = current.slice(dot + 1)
  }
  return null
}

function overrideFor(domain) {
  if (directDomains.value.includes(domain)) return 'direct'
  if (isVpnOnly(domain)) return 'vpn'
  if (isDpiOnly(domain)) return 'dpi'
  return 'auto'
}

function refreshStatus() {
  window.dispatchEvent(new Event('wpc:status-refresh'))
}

async function setOverride(domain, route) {
  stateBusy.value = `${domain}:route`
  try {
    await post('/api/extra', { action: 'route-set', domain, route })
    notify(`${domain}: маршрут ${route}`)
    refreshStatus()
  } catch {
    /* тост уже показан */
  } finally {
    stateBusy.value = ''
  }
}

async function toggleBroken(domain) {
  const current = !!stateFor(domain)?.directBroken
  stateBusy.value = `${domain}:broken`
  try {
    await post('/api/domain-state', { domain, directBroken: !current })
    notify(current ? `${domain}: пометка снята, авто-проба снова активна` : `${domain}: помечен «Напрямую не открывается»`)
    refreshStatus()
  } catch {
    /* тост уже показан */
  } finally {
    stateBusy.value = ''
  }
}

function openProbe(domain) {
  if (editingProbe.value === domain) {
    editingProbe.value = ''
    return
  }
  const state = stateFor(domain) || {}
  probeDraft.value = {
    probeUrl: state.probeUrl || `https://${domain}/`,
    probeExpect: state.probeExpect || '',
  }
  editingProbe.value = domain
}

async function saveProbe(domain) {
  stateBusy.value = `${domain}:probe`
  try {
    await post('/api/domain-state', {
      domain,
      probeUrl: probeDraft.value.probeUrl,
      probeExpect: probeDraft.value.probeExpect,
    })
    notify(`${domain}: параметры контентной пробы сохранены`)
    editingProbe.value = ''
    refreshStatus()
  } catch {
    /* тост уже показан */
  } finally {
    stateBusy.value = ''
  }
}

function routeInfo(domain) {
  return routes.value[domain] || null
}

function pinFor(domain) {
  let current = String(domain || '').toLowerCase()
  while (current.includes('.')) {
    if (pins.value[current]) return { domain: current, slug: pins.value[current] }
    current = current.slice(current.indexOf('.') + 1)
  }
  return null
}

function profileConfig(slug) {
  return xrayConfigs.value.find((item) => item.slug === slug) || null
}

function profileTitle(domain) {
  const pin = pinFor(domain)
  if (!pin) return 'Закрепить конкретный Xray-профиль'
  return `Xray-профиль: ${profileConfig(pin.slug)?.name || pin.slug}`
}

function openProfile(domain) {
  profileDomain.value = domain
  profileOpen.value = true
}

async function saveProfile(slug) {
  const domain = profileDomain.value
  try {
    await profileAction.mutateAsync({ domain, slug })
    notify(slug ? `${domain}: профиль закреплён` : `${domain}: закрепление снято`)
    profileOpen.value = false
  } catch {
    /* тост показан */
  }
}

function pinnedChannel(domain) {
  const info = routeInfo(domain)
  const items = []
  if (info?.wireguard && info.wireguard.code !== '000') {
    items.push({ name: 'WireGuard', ms: info.wireguard.ms })
  }
  if (info?.vless && info.vless.code !== '000') {
    items.push({ name: 'VLESS', ms: info.vless.ms })
  }
  if (!items.length) return props.s.vpnDefault === 'vless' ? 'VLESS' : 'WireGuard'
  return items.sort((a, b) => a.ms - b.ms)[0].name
}

function routeBadge(domain) {
  const pin = pinFor(domain)
  if (pin) {
    const config = profileConfig(pin.slug)
    if (!config || !config.valid) {
      return { variant: 'destructive', text: 'Xray · профиль недоступен' }
    }
    return { variant: 'success', text: `Xray · ${config.name}` }
  }
  const state = stateFor(domain)
  const override = overrideFor(domain)
  if (state?.directBroken) {
    const method = state.lastRoute === 'dpi' ? 'DPI' : state.lastRoute === 'vpn' ? 'VPN' : 'напрямую (нет способа)'
    return {
      variant: state.lastRoute === 'direct' ? 'destructive' : 'warning',
      text: `Напрямую не открывается → ${method}${state.dpiStrategy && state.lastRoute === 'dpi' ? ` · ${state.dpiStrategy}` : ''}`,
    }
  }
  if (override === 'vpn') return { variant: 'success', text: 'Только VPN' }
  if (override === 'dpi') return { variant: 'warning', text: 'Через DPI (fallback VPN)' }
  if (override === 'direct') return { variant: 'outline', text: 'Напрямую' }
  if (state?.lastRoute === 'dpi') return { variant: 'warning', text: `DPI${state.dpiStrategy ? ` · ${state.dpiStrategy}` : ''}` }
  if (state?.lastRoute === 'vpn') return { variant: 'success', text: 'VPN' }
  if (state?.lastRoute === 'direct') return { variant: 'outline', text: 'Напрямую' }
  const info = routeInfo(domain)
  if (!info) return { variant: 'outline', text: 'не проверено' }
  if (info.route === 'wireguard') return { variant: 'success', text: 'WireGuard' }
  if (info.route === 'vless') return { variant: 'warning', text: 'VLESS' }
  return { variant: 'outline', text: 'Напрямую' }
}

function routeTitle(domain) {
  const pin = pinFor(domain)
  if (pin) {
    const config = profileConfig(pin.slug)
    const name = config?.name || pin.slug
    const scope =
      pin.domain === domain ? '' : ` (правило для ${pin.domain})`
    return config?.valid
      ? `Xray-профиль: ${name}${scope}\nПравило «Напрямую» имеет приоритет`
      : `Профиль ${pin.slug}${scope} удалён или невалиден — домен будет блокироваться`
  }
  const state = stateFor(domain)
  const lines = []
  if (state) {
    if (state.directBroken) lines.push('Пометка: напрямую не открывается')
    if (state.directManual) lines.push('Пометка задана вручную')
    if (state.dpiStrategy) lines.push(`DPI-стратегия: ${state.dpiStrategy}`)
    if (state.dpiOk === true) lines.push('DPI-проба: успешно')
    if (state.dpiOk === false) lines.push('DPI-проба: не помогло')
    if (state.lastRoute) lines.push(`Фактический маршрут: ${state.lastRoute}`)
    if (state.lastError) lines.push(`Ошибка: ${state.lastError}`)
    if (state.lastChecked) {
      lines.push(`Проверено: ${new Date(state.lastChecked * 1000).toLocaleString()}`)
    }
  } else {
    lines.push('Домен ещё не проверялся')
  }
  lines.push(`Override: ${overrideFor(domain)}`)
  return lines.join('\n')
}

function openAdd(direct = false) {
  addDirect.value = direct
  addOpen.value = true
}

async function add(domain) {
  try {
    await addAction.mutateAsync({ domain, direct: addDirect.value })
    notify('Домен добавлен: ' + domain)
    return true
  } catch {
    return false
  }
}

async function submitAdd(output) {
  const ok = await add(output.domain)
  if (ok) addOpen.value = false
  return ok
}

async function remove(domain, direct) {
  if (!confirm(`Убрать ${domain} из «${direct ? 'Напрямую' : 'авто-списка'}»?`)) return
  const key = `${direct ? 'direct' : 'auto'}:${domain}`
  removing.value = key
  try {
    await removeAction.mutateAsync({ domain, direct })
    notify('Домен убран')
  } catch {
    /* тост показан */
  } finally {
    removing.value = ''
  }
}

async function toggleVpnOnly(domain) {
  const pinned = isVpnOnly(domain)
  pinning.value = domain
  try {
    await post('/api/extra', {
      action: pinned ? 'vpn-only-remove' : 'vpn-only-add',
      domain,
    })
    notify(pinned ? `${domain}: снова авто` : `${domain}: всегда через VPN`)
  } catch {
    /* тост показан */
  } finally {
    pinning.value = ''
  }
}

async function checkOne(domain) {
  checking.value = domain
  try {
    await checkAction.mutateAsync(domain)
    notify('Проверка маршрута запущена')
  } catch {
    /* тост показан */
  } finally {
    checking.value = ''
  }
}

async function checkAll() {
  try {
    await checkAction.mutateAsync('')
    notify('Проверка всех маршрутов запущена')
  } catch {
    /* тост показан */
  }
}
</script>

<template>
  <Card
    title="Маршрутизация доменов"
    description="Автоматическая цепочка: контентная проба напрямую → «Напрямую не открывается» → DPI → VPN. Проверка раз в 10 минут."
  >
    <template #icon>
      <ListFilter class="h-4 w-4 text-primary" />
    </template>

    <div class="space-y-3">
      <div class="flex flex-wrap justify-end gap-2">
        <Button
          size="sm"
          variant="outline"
          :loading="checkAction.isLoading.value"
          :disabled="checkAction.isLoading.value || !autoDomains.length"
          @click="checkAll"
        >
          <Activity class="h-3.5 w-3.5" />
          Проверить все
        </Button>
        <Button size="sm" @click="openAdd(false)">
          <Plus class="h-3.5 w-3.5" />
          Добавить домен
        </Button>
      </div>

      <details open class="rounded-lg border bg-muted/30 px-3 py-2">
        <summary class="flex cursor-pointer flex-wrap items-center gap-2 text-sm">
          <Badge variant="secondary">AUTO</Badge>
          <span class="font-medium">Домены с авто-маршрутом</span>
          <span class="text-xs text-muted-foreground">{{ autoDomains.length }}</span>
        </summary>
        <div class="mt-3 space-y-2">
          <p class="text-xs text-muted-foreground">
            Сначала проверяем реальный контент напрямую (не только HTTP-код). Если напрямую
            не открывается — ставим пометку и пробуем DPI с автоподбором стратегии, затем VPN.
            Выключенные способы пропускаются. Override: auto / напрямую / через DPI / только VPN.
            Поддомены наследуют правила.
          </p>
          <ul v-if="autoDomains.length" class="divide-y rounded-lg border">
            <li
              v-for="item in autoDomains"
              :key="item"
              class="px-3 py-2 text-sm"
            >
              <div class="flex flex-wrap items-center justify-between gap-2">
                <span class="min-w-0 break-all font-mono text-xs">{{ item }}</span>
                <div class="flex flex-wrap items-center gap-1.5">
                  <Badge
                    :variant="routeBadge(item).variant"
                    :title="routeTitle(item)"
                    class="whitespace-nowrap"
                  >
                    {{ routeBadge(item).text }}
                  </Badge>
                  <select
                    class="h-8 rounded-md border bg-background px-2 text-xs"
                    :value="overrideFor(item)"
                    :disabled="!!stateBusy || !!checking || !!removing"
                    :aria-label="`Override маршрута для ${item}`"
                    @change="setOverride(item, $event.target.value)"
                  >
                    <option value="auto">auto</option>
                    <option value="direct">напрямую</option>
                    <option value="dpi">через DPI</option>
                    <option value="vpn">только VPN</option>
                  </select>
                  <Button
                    size="sm"
                    variant="ghost"
                    :loading="stateBusy === `${item}:broken`"
                    :disabled="!!stateBusy || !!checking || !!removing"
                    :title="stateFor(item)?.directBroken ? 'Снять пометку «Напрямую не открывается»' : 'Пометить «Напрямую не открывается»'"
                    :aria-label="`Пометка «Напрямую не открывается» для ${item}`"
                    @click="toggleBroken(item)"
                  >
                    {{ stateFor(item)?.directBroken ? 'Снять пометку' : 'Не открывается' }}
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    :disabled="!!stateBusy"
                    :title="`Контентная проба для ${item}`"
                    @click="openProbe(item)"
                  >
                    Проба
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    :disabled="!!checking || !!removing || !!pinning || profileAction.isLoading.value || !!stateBusy"
                    :aria-label="`Xray-профиль для ${item}`"
                    :title="profileTitle(item)"
                    @click="openProfile(item)"
                  >
                    <Server
                      class="h-3.5 w-3.5"
                      :class="pinFor(item) ? 'fill-current text-primary' : ''"
                    />
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    :loading="pinning === item"
                    :disabled="!!checking || !!removing || !!pinning || !!stateBusy"
                    :aria-label="`Всегда через VPN: ${item}`"
                    :title="
                      isVpnOnly(item)
                        ? 'Вернуть авто-выбор маршрута'
                        : 'Всегда через VPN, даже если прямой ответ 200'
                    "
                    @click="toggleVpnOnly(item)"
                  >
                    <Pin class="h-3.5 w-3.5" :class="isVpnOnly(item) ? 'fill-current' : ''" />
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    :loading="checking === item"
                    :disabled="!!checking || !!removing || !!pinning || !!stateBusy"
                    :aria-label="`Проверить ${item}`"
                    :title="`Проверить ${item}`"
                    @click="checkOne(item)"
                  >
                    <Activity class="h-3.5 w-3.5" />
                  </Button>
                  <Button
                    size="sm"
                    variant="ghost"
                    :loading="removing === `auto:${item}`"
                    :disabled="!!removing || !!checking || !!pinning || !!stateBusy"
                    :aria-label="`Удалить ${item}`"
                    :title="`Удалить ${item}`"
                    @click="remove(item, false)"
                  >
                    <Trash2 class="h-3.5 w-3.5" />
                  </Button>
                </div>
              </div>
              <div v-if="editingProbe === item" class="mt-2 grid gap-2 rounded-md border bg-background p-2 sm:grid-cols-[1fr_1fr_auto]">
                <input
                  v-model="probeDraft.probeUrl"
                  class="h-8 rounded-md border bg-background px-2 font-mono text-xs"
                  placeholder="URL пробы (https://...)"
                  aria-label="URL контентной пробы"
                />
                <input
                  v-model="probeDraft.probeExpect"
                  class="h-8 rounded-md border bg-background px-2 font-mono text-xs"
                  placeholder="Ожидаемая подстрока в ответе (необязательно)"
                  aria-label="Ожидаемый контент пробы"
                />
                <Button size="sm" :loading="stateBusy === `${item}:probe`" @click="saveProbe(item)">
                  Сохранить пробу
                </Button>
              </div>
            </li>
          </ul>
          <p v-else class="text-xs text-muted-foreground">Пока пусто. Добавьте домен.</p>
        </div>
      </details>

      <details class="rounded-lg border bg-muted/30 px-3 py-2">
        <summary class="flex cursor-pointer flex-wrap items-center gap-2 text-sm">
          <Badge variant="outline">DIRECT</Badge>
          <span class="font-medium">Напрямую (локальная сеть / внешний VPN-маршрут)</span>
          <span class="text-xs text-muted-foreground">{{ directDomains.length }}</span>
        </summary>
        <div class="mt-3 space-y-2">
          <p class="text-xs text-muted-foreground">
            Всегда мимо VPN — через системные маршруты локальной сети или внешнего VPN-маршрута.
            Имеет приоритет над авто-маршрутом. Поддомены учитываются.
          </p>
          <div class="flex justify-end">
            <Button size="sm" variant="outline" @click="openAdd(true)">
              <Plus class="h-3.5 w-3.5" />
              Добавить напрямую
            </Button>
          </div>
          <ul v-if="directDomains.length" class="divide-y rounded-lg border">
            <li
              v-for="item in directDomains"
              :key="item"
              class="flex items-center justify-between px-3 py-1.5 text-sm"
            >
              <span class="font-mono text-xs">{{ item }}</span>
              <Button
                size="sm"
                variant="ghost"
                :loading="removing === `direct:${item}`"
                :disabled="!!removing || !!checking"
                :aria-label="`Удалить ${item}`"
                :title="`Удалить ${item}`"
                @click="remove(item, true)"
              >
                <Trash2 class="h-3.5 w-3.5" />
              </Button>
            </li>
          </ul>
          <p v-else class="text-xs text-muted-foreground">Пока пусто.</p>
        </div>
      </details>
    </div>

    <Dialog
      :open="addOpen"
      title="Добавить домен"
      :description="
        addDirect
          ? 'Домен всегда будет идти напрямую, мимо VPN.'
          : 'Маршрут для домена будет выбран автоматически по скорости.'
      "
      @close="addOpen = false"
    >
      <DomainAddForm
        :submit="submitAdd"
        :loading="addAction.isLoading.value"
        :disabled="!!removing"
      />
    </Dialog>

    <DomainXrayProfileDialog
      :open="profileOpen"
      :domain="profileDomain"
      :configs="xrayConfigs"
      :pins="pins"
      :busy="profileAction.isLoading.value"
      @close="profileOpen = false"
      @save="saveProfile"
    />
  </Card>
</template>
