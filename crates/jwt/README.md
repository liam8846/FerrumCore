# JWT 驗證器

預設只有錯誤型別。選用 verify 或統一入口 jwt 後，Verifier::load 依父期限雙讀受控本機單行 JSON 文件，限制 8 KiB 及一至八個不重複公鑰。目錄與檔案僅允許受信任的管理者寫入，使用同一目錄的原子替換。拒絕符號連結、控制字元、無效或弱金鑰。issuer 與 audience 各為 1 至 256 個可見 ASCII 字元。keys 陣列元素只有 kid 與 x，前者為至多 48 個英數、句點、連字號或底線，後者為 32 位元組 Ed25519 公鑰的無填充 Base64url。只放公鑰，不接受遠端來源。輪替依序發布新舊並存、切換受信任外部簽發者，待舊權杖到期後再移除舊鍵，緊急撤銷立即移除。

採 RFC 8725 的固定用途策略。權杖最多 4089 位元組，受保護標頭編碼最多 512 位元組，僅允許 alg 為 EdDSA、typ 為 at+jwt、kid 精確命中一把鍵。只接受單一字串 iss 與 aud。sub 限 1 至 120 個識別字元，jti 限 16 至 128 個，同 kid 字元集合。scope 為不重複、單一空格分隔的 1 至 64 個權限，每項至多 64 個字元。iat、nbf、exp 為非負整數 Unix 秒，須滿足 iat ≤ nbf ≤ 現在 < exp，總效期至多 300 秒，無時鐘寬限。拒絕額外宣告、重複欄位及不合規格式。不得記錄憑證與識別碼。

Verified 僅是經驗章的宣告，仍須查核即時撤銷及授權。不提供簽發、更新或動態下載。cargo xtask jwt 使用 Node.js 程序內一次性金鑰測試跨實作驗章及輪替，權杖只經標準輸入傳遞。Release 時間不含檔案讀取與應用授權。

## JWT 身分查詢

編入 jwt，並在 [modules.jwt] 設 enabled=true 與正整數 generation。FERRUM_JWT_DIRECTORY 指向受控絕對目錄，放置 keys-1.json 等對應世代的不可變公鑰政策與 active.json。停用時不要求檔案或背景工作。只在可信代理確認 HTTPS 後使用。GET /api/v1/jwt/me 明確要求 Bearer 和 identity.read。另啟用 auth、Cookie 及 [modules.identity] 的 enabled=true 才開放 GET /api/v1/identity/me 以 Session 或 JWT 擇一。兩個端點以 JWT 存取時均須具備 `identity.read`。混合端點以 `with_jwt_scope` 附加 JWT 範圍，Session 沿用既有需求。額外範圍與端點共用範圍同時生效，OpenAPI 的 `x-jwt-required-scopes` 列出 JWT 所需的範圍。帶有 Authorization 和 Cookie 時拒絕，驗證失敗不切換。JWT 主體固定有 jwt. 前綴。Session 路徑維持原本 PostgreSQL 撤銷檢查。

active.json 是單行 JSON 物件，包含 issuer、audience 及 entries 陣列，各項必須包含 sub、jti、expires（Unix 秒）和 scopes（字串陣列）。簽發者與受眾必須為 1 至 256 個可見 ASCII 字元。每個 sub 為 1 至 120 個字元，jti 為 16 至 128 個字元，僅准英數與 `._-`。拒絕重複 jti、超過 64 項或重複的範圍、未知或重複欄位，以及把公鑰、宣告或授權物件改為位置陣列。任何無效項目都會使整份允許清單失效。撤銷時以同一目錄的原子替換移除對應項目，所有實例必須使用具一致讀取保證的同一權威來源。禁止非同步鏡像與本機權限快取。每次請求雙讀並比對，檔案最多 64 KiB、256 項。每服務最多 16 個阻塞工作，期限採父期限與 500 毫秒的較早者，已執行的阻塞工作即使逾時也持有許可至完成。缺少授權回 401、權限不足回 403、讀取異常或容量不足回 503。讀取後才撤銷不追溯已完成的授權決策。

輪替先發布新世代檔，再原子更新設定 generation。只有整體路由準備成功才切換。失敗保留前一世代，執行中拒絕倒退。同世代不重讀金鑰，重啟時部署方須保障設定不可回滾。緊急撤銷先移除允許項目並封鎖端點。停用先封鎖兩個新增路徑，停用 identity 與 jwt 後重啟，再移除 Feature。不得將複製舊檔案作為撤銷復原方式。

## 文件範例驗證

`examples/public.json` 僅含供文件測試載入的一次性 Ed25519 公鑰及保留範例網域，沒有私鑰。不得作為部署政策或轉入授權清單。`cargo test --locked -p ferrumcore-jwt --features verify --doc` 實際載入此檔，核對簽發者及受眾，並拒絕逾期操作及錯誤權杖。正向驗章與簽章輪替另由工作區的 `cargo xtask jwt` 在執行時產生獨立金鑰驗證。
