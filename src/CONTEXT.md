# Frontend (`src/`) — контекст

React 18 UI. Говорит с ядром только через фасад `src/ipc/client.ts`
(единственный потребитель генерируемого `src/ipc/bindings.ts`).

## Language

**Body completion**:
Чистый ответ на вопрос «что покажет suggest-виджет в этой позиции тела запроса» —
`computeCompletion(fullText, caretOffset, {schema, vars})` в
`src/features/bodyview/completion.ts`. Единственный дом ветвления var-vs-schema,
range-математики и правил вставки; Monaco-регистрация и auto-trigger в BodyView —
только потребители (`source: "vars" | "schema" | null`).
_Avoid_: повторная реализация ветвления в провайдере или обработчиках клавиш.

**Method kind в UI**:
Термин — в `crates/handshaker-core/CONTEXT.md`. UI вычисляет вид метода из каталога
рефлексии в одном месте панели; пока каталога нет, вид **неизвестен** (не «unary»): бейджа
нет, контролы как у unary. Пока вызов жив, контролы следуют виду, с которым он открыт; без
каталога — виду последнего выполненного вызова шага.
_Avoid_: хранить вид на черновике / сохранённом запросе; считать неизвестный вид unary.

**Call record**:
Одна завершённая wire-попытка из Focus, замороженная в момент терминального перехода.
Неизменяема, ключ — request id попытки; это не Step. Пишет её только
`src/features/workflow/callLifecycle.ts` (через `historyStore.record`), фичи не пишут.
_Avoid_: обрезать запрос записи (ядро режет только сообщения и inline JSON).

**Call history**:
Ограниченный (200) персистентный журнал call records, новые сверху. Порядок и лимит
задаёт только ядро (`retain_newest`), фронтенд не сортирует. Показывает его History dock:
строка открывает запрос в Focus без отправки, Re-run отправляет один раз и даёт новую запись.
Очистка всего журнала — `historyStore.clear` после подтверждения в доке: ядро одним переименованием уносит каталог `history/` в соседний `history.clearing/` и удаляет его, так что сбой оставляет журнал либо целым, либо пустым.
_Avoid_: путать с executed step — снимком выполненного вызова в памяти; история его не
питает и не питается им.

**Edit buffer**:
The local state of an edited Collection Overview block (Variables, Links, Auth) or of the
Auth and Body tabs of an HTTP draft. Every change goes to its edit session. The buffer
reseeds only when the collection, the draft or the `seed` of the replaced value changes,
so a save echo never replaces open input. An untouched setting follows the saved value.
A Variables row without a unique name keeps its last complete entry in the save, and only
its remove button deletes that entry. A saved name stays reserved for its row until a save
with the row's new name is sent.
_Avoid_: a fully controlled field whose value comes from the store on every render.

**Edit session**:
One editor of one saved target: a collection setting or a whole request template. It lives
in `src/features/catalog/catalogEdits.ts`, above the editors, and holds the **original**
(the confirmed value the input started from), the latest input and the unsent changes.
An accepted save becomes the next original. A failure, conflict or 30 seconds without a
reply stops the session, and only a reload starts it again. A closed editor's session ends
with its last save and leaves no draft behind.
_Avoid_: retrying a write, or taking another writer's value as the original of typed input.

**Detached draft**:
A Focus draft bound to a saved request that it may differ from, as a History call can. It
keeps the request's variables and history origin, and autosave to the original is off. The
user saves it as a copy or reloads the request.
_Avoid_: comparing by origin alone. The same request ID can hold a newer template.

**Empty auth header/prefix**:
Пустой Header name в auth-конфиге — состояние только буфера правки. При persist
пусто → дефолт вида (`authorization` / `x-api-key`); стор пустого header name
не хранит, нормализация — момент сохранения, не момент ввода. Обратная сторона
той же нормализации — **placeholder seeding**: `configToForm` сеет поле Header name
пустым, когда сохранённое значение равно дефолту вида, так что дефолт показывается
серым placeholder'ом, а не как ввод пользователя. Prefix при этом **не**
placeholder-mapped: пустой prefix round-trip'ится как пустой («no prefix» — значимое
состояние), поле prefix у API key всегда видимо и редактируемо.
_Avoid_: показывать дефолтный header как значение поля или прятать сохранённый prefix.

**Bearer — presentation label**:
Bearer не хранится как отдельный вид: `env_var` с header `authorization` + prefix
`Bearer ` рендерится как Bearer, в какой бы вкладке его ни ввели. Одна каноническая
пара → одно каноническое представление; переворот вкладки после re-open принят.
_Avoid_: хранить «выбранную вкладку» — вид выводится из пары header/prefix.

**Смена вида auth — риск затирания (accepted risk)**:
Переключение вида авторизации persist'ится немедленно, и стор держит только
активный вариант конфига; поля неактивного варианта не сохраняются параллельно.
Единственная защита — локальный буфер правки. Toast/undo нет — потеря полей прежнего вида при переключении принята
сознательно.
_Avoid_: undo-стек или хранение всех вариантов «на всякий случай» — стор всегда
про один активный вариант.

**Мёртвые имена окружений в «Apply in environments»**:
Имя в gating-списке `environments`, которого больше нет в env-списке (окружение
удалили/переименовали), помечается зачёркнутым (line-through + hint «deleted») и в
поповере, и в кнопке-сводке; его можно снять галочкой, чтобы вычистить список.
Каскада на переименование/удаление окружения нет — само гейтинг-поведение не
меняется (мёртвое имя просто никогда не матчится).
_Avoid_: скрывать мёртвые имена или автоматически вычищать их из стора.

**«Get token» vs Send — область резолва (accepted risk)**:
Кнопка «Get token» резолвит `{{vars}}` в OAuth2-полях только против активного
окружения; Send те же поля резолвит против env + переменных коллекции. Расхождение
областей принято сознательно — «Get token» сохраняет строгое (env-only) поведение
тест-воркфлоу.
_Avoid_: считать подсветку в OAuth2-полях (env + collection) обещанием того, что
разрешит «Get token».
