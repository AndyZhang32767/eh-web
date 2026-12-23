'use strict';

const i18n = (() => {
  const languages = Object.freeze([
    ['zh-CN', '简体中文', 'Simplified Chinese'],
    ['zh-TW', '正體中文', 'Traditional Chinese'],
    ['en', 'English', 'English'],
  ]);
  const validCodes = languages.map(([code]) => code);
  const root = document.documentElement;

  const DICT = {
    'zh-TW': {
      '欢迎': '歡迎',
      '欢迎使用 EH Web': '歡迎使用 EH Web',
      '选择界面语言，稍后也可以在管理中更改。': '選擇介面語言，稍後也可以在管理中變更。',
      '设置进度': '設定進度',
      '开始设置': '開始設定',
      '下一步': '下一步',
      '跳过': '略過',
      '完成设置': '完成設定',
      '保存并继续': '儲存並繼續',
      '管理员密码': '管理員密碼',
      '设置管理员密码': '設定管理員密碼',
      '使用 6 位数字保护应用和已绑定的平台账号。': '使用 6 位數字保護應用程式和已綁定的平台帳號。',
      '确认密码': '確認密碼',
      '两次输入的密码不一致': '兩次輸入的密碼不一致',
      '请输入 6 位数字': '請輸入 6 位數字',
      '外部访问': '外部存取',
      '默认仅限本机使用。只在可信网络中允许其他设备访问。': '預設僅限本機使用。只在可信任的網路中允許其他裝置存取。',
      '允许其他设备访问': '允許其他裝置存取',
      '访问端口': '存取連接埠',
      '访问协议': '存取協定',
      'HTTP（局域网）': 'HTTP（區域網路）',
      '远程访问已关闭': '遠端存取已關閉',
      '正在检查访问状态…': '正在檢查存取狀態…',
      '请在服务所在电脑的本机页面修改访问设置。': '請在伺服器所在電腦的本機頁面修改存取設定。',
      'SSL 设置': 'SSL 設定',
      '使用 HTTPS 加密连接。没有证书可以稍后设置。': '使用 HTTPS 加密連線。沒有憑證可以稍後設定。',
      '启用时上传站点证书和私钥，可附加一个中间证书链文件。': '啟用時上傳網站憑證和私鑰，可附加一個中繼憑證鏈檔案。',
      '已保存证书和私钥。留空可继续使用现有证书。': '已儲存憑證和私鑰。留空可繼續使用現有憑證。',
      '请同时上传站点证书和私钥。': '請同時上傳網站憑證和私鑰。',
      '普通用户': '一般使用者',
      '添加普通用户': '新增一般使用者',
      '为每位用户设置独立密码。保存后可以继续添加。': '為每位使用者設定獨立密碼。儲存後可以繼續新增。',
      '添加账号': '新增帳號',
      '暂无普通用户': '尚無一般使用者',
      '备注名': '備註名稱',
      '密码': '密碼',
      '更改密码': '變更密碼',
      '删除账号': '刪除帳號',
      '账号已添加': '帳號已新增',
      '平台账号': '平台帳號',
      '使用 E-Hentai 账号登录，应用会自动检查 ExHentai 权限。': '使用 E-Hentai 帳號登入，應用程式會自動檢查 ExHentai 權限。',
      '使用账号设置中生成的 API Key 登录。': '使用帳號設定中產生的 API Key 登入。',
      '登录后可同步收藏和浏览历史。': '登入後可同步收藏和瀏覽紀錄。',
      '登录并继续': '登入並繼續',
      'Web 登录': '網頁登入',
      '生成 API Key': '產生 API Key',
      '用户名': '使用者名稱',
      '账号已连接': '帳號已連線',
      '选择外观': '選擇外觀',
      '选择主题即可预览并保存。': '選擇主題即可預覽並儲存。',
      '识别剪贴板': '辨識剪貼簿',
      '粘贴链接或车号': '貼上連結或車號',
      '未识别到链接或车号': '未辨識到連結或車號',
      '链接过多，请分批粘贴': '連結過多，請分批貼上',
      '跳到主要内容': '跳至主要內容',
      '首页': '首頁',
      '热门': '熱門',
      '每周': '每週',
      '订阅': '訂閱',
      '推荐': '推薦',
      '随机': '隨機',
      '收藏': '收藏',
      '历史': '歷史',
      '下载': '下載',
      '管理': '管理',
      '账号': '帳號',
      '关于': '關於',
      '搜索指引': '搜尋指引',
      '展开导航': '展開導覽',
      '折叠导航': '收合導覽',
      '主导航': '主導覽',
      '站点': '站點',
      '搜索': '搜尋',
      '标题或中文标签': '標題或中文標籤',
      '清除搜索': '清除搜尋',
      '分类与筛选': '分類與篩選',
      '当前为卡片，切换到列表': '目前為卡片，切換至列表',
      '当前为列表，切换到卡片': '目前為列表，切換至卡片',
      '加载中': '載入中',
      '重试': '重試',
      '没有结果': '沒有結果',
      '正在加载下一页…': '正在載入下一頁…',
      '已加载全部内容': '已載入全部內容',
      '全部收藏': '全部收藏',
      '收藏夹': '收藏夾',
      '每周期数': '每週期數',
      '排序': '排序',
      '分类': '分類',
      '上传者': '上傳者',
      '评分': '評分',
      '选择评分': '選擇評分',
      '加载更多评论': '載入更多評論',
      '返回': '返回',
      '返回画廊': '返回畫廊',
      '开始阅读': '開始閱讀',
      '阅读': '閱讀',
      '下载失效': '下載失效',
      '♡ 收藏': '♡ 收藏',
      '♥ 已收藏': '♥ 已收藏',
      '原网页': '原網頁',
      '分享': '分享',
      '缩略图': '縮圖',
      '暂无评论': '暫無評論',
      '暂无缩略图': '暫無縮圖',
      'SSL设置': 'SSL 設定',
      'HTTP 自动跳转到 HTTPS': 'HTTP 自動轉址到 HTTPS',
      '限制登录会话有效期': '限制登入工作階段有效期',
      '有效期（分钟）': '有效期（分鐘）',
      '保存会话设置': '儲存工作階段設定',
      '会话设置已保存': '已儲存工作階段設定',
      '未限制有效期': '未限制有效期',
      '从登录时开始计时。缩短有效期会同时限制已有会话的剩余时间，延长或关闭限制从下次登录生效。': '從登入時開始計時。縮短有效期會同時限制現有工作階段的剩餘時間，延長或關閉限制從下次登入生效。',
      '启用 SSL': '啟用 SSL',
      '应用 SSL 设置': '套用 SSL 設定',
      '正在应用 SSL 设置…': '正在套用 SSL 設定…',
      '外部访问地址': '外部存取網址',
      'EH Web HTTPS 监听端口': 'EH Web HTTPS 監聽連接埠',
      '通过同机 Nginx 反向代理': '透過同機 Nginx 反向代理',
      '站点证书（PEM）': '站點憑證（PEM）',
      '私钥（PEM）': '私鑰（PEM）',
      '中间证书链（可选）': '中繼憑證鏈（選填）',
      '分享链接管理': '分享連結管理',
      '复制链接': '複製連結',
      '重置链接': '重設連結',
      '暂无分享链接': '暫無分享連結',
      '分享链接已复制': '已複製分享連結',
      '章节列表': '章節列表',
      '缩略图分页': '縮圖分頁',
      '‹ 上一页': '‹ 上一頁',
      '下一页 ›': '下一頁 ›',
      '评论': '評論',
      '收藏到': '收藏至',
      '备注': '備註',
      '保存': '儲存',
      '取消收藏': '取消收藏',
      '关闭': '關閉',
      '封面': '封面',
      '首页预览': '首頁預覽',
      '本地下载': '本機下載',
      '全宽': '全寬',
      '阅读宽度': '閱讀寬度',
      '跳转页码': '跳轉頁碼',
      '选择页码': '選擇頁碼',
      '页面导航': '頁面導覽',
      '暂无下载任务。': '暫無下載任務。',
      '下载功能已停用。': '下載功能已停用。',
      '暂停': '暫停',
      '继续下载': '繼續下載',
      '重新下载': '重新下載',
      '删除记录': '刪除紀錄',
      '待下载': '待下載',
      '下载中': '下載中',
      '正在暂停': '正在暫停',
      '已暂停': '已暫停',
      '下载失败': '下載失敗',
      '已完成': '已完成',
      '已下载': '已下載',
      '当前站点暂无阅读记录。': '目前站點暫無閱讀紀錄。',
      '继续阅读': '繼續閱讀',
      '移除': '移除',
      '关于 EH Web': '關於 EH Web',
      '用于浏览 E-Hentai 和 ExHentai 的自托管网页服务，提供 Windows 桌面应用。': '用於瀏覽 E-Hentai、ExHentai、nhentai 與 18comic 的自架網頁服務，提供 Windows 桌面應用程式。',
      '点击示例可直接搜索。中文标签可搭配命名空间，例如「语言:汉语」。': '點擊範例可直接搜尋。中文標籤可搭配命名空間，例如「語言:漢語」。',
      'EHWiki 完整搜索语法': 'EHWiki 完整搜尋語法',
      '站点账号': '站點帳號',
      '站点账号切换': '站點帳號切換',
      '网络与站点': '網路與站點',
      'HTTP 代理（留空为直连）': 'HTTP 代理（留空為直連）',
      '默认站点': '預設站點',
      '保存设置': '儲存設定',
      '远程访问': '遠端存取',
      '下载设置': '下載設定',
      '启用下载': '啟用下載',
      '下载位置': '下載位置',
      '并发下载数量（1–50 张）': '並行下載數量（1–50 張）',
      '下载图片解析度': '下載圖片解析度',
      '以升序下载': '以升序下載',
      '选择文件夹': '選擇資料夾',
      '保存下载设置': '儲存下載設定',
      '下载设置已保存。': '下載設定已儲存。',
      '正在读取设置…': '正在讀取設定…',
      '每个画廊会保存为独立文件夹，页码从 1 开始。': '每個畫廊會儲存為獨立資料夾，頁碼從 1 開始。',
      '请在运行服务的电脑上设置下载位置。': '請在執行服務的電腦上設定下載位置。',
      '外观': '外觀',
      '选择主题': '選擇主題',
      '跟随系统': '跟隨系統',
      '跟随站点': '跟隨站點',
      '现代浅色 / 现代深色': '現代淺色 / 現代深色',
      'EH / EX / NH / JM 经典': 'EH / EX / NH / JM 經典',
      '经典浅色': '經典淺色',
      '经典深色': '經典深色',
      'NH 经典': 'NH 經典',
      'JM 经典': 'JM 經典',
      '现代浅色': '現代淺色',
      '现代深色': '現代深色',
      '纯黑': '純黑',
      '正在保存主题…': '正在儲存主題…',
      '主题已保存。': '主題已儲存。',
      '语言': '語言',
      '界面语言': '介面語言',
      '选择语言': '選擇語言',
      '正在保存语言…': '正在儲存語言…',
      '语言已保存。': '語言已儲存。',
      '阅读设置': '閱讀設定',
      '预加载图片（0–100 页，0 为关闭）': '預載圖片（0–100 頁，0 為關閉）',
      '阅读图片解析度': '閱讀圖片解析度',
      '自动（站点分辨率）': '自動（站點解析度）',
      '保存阅读设置': '儲存閱讀設定',
      '阅读设置已保存。': '閱讀設定已儲存。',
      '图片缓存': '圖片快取',
      '当前缓存占用': '目前快取佔用',
      '缓存大小上限（MB，默认 128，0 为关闭）': '快取大小上限（MB，預設 128，0 為關閉）',
      '保存缓存设置': '儲存快取設定',
      '清除缓存': '清除快取',
      '缓存设置已保存。': '快取設定已儲存。',
      '确定清除全部本地图片缓存？': '確定要清除全部本機圖片快取嗎？',
      '已清除全部图片缓存。': '已清除全部圖片快取。',
      '已清除全部图片缓存': '已清除全部圖片快取',
      '下载已完成，已切换至本地缓存模式': '下載已完成，已切換至本機快取模式',
      '历史记录': '歷史紀錄',
      '浏览记录（0–2000，0 为关闭并清空）': '瀏覽紀錄（0–2000，0 為關閉並清空）',
      '搜索记录（1–10 条）': '搜尋紀錄（1–10 筆）',
      '保存历史设置': '儲存歷史設定',
      '清除搜索记录': '清除搜尋紀錄',
      '中文标签词库': '中文標籤詞庫',
      '标签词库': '標籤詞庫',
      '词库来源': '詞庫來源',
      'EhPanda-Team（自动匹配语言）': 'EhPanda-Team（自動對應語言）',
      'EhPanda-Team 数据来源': 'EhPanda-Team 資料來源',
      '正在检查词库…': '正在檢查詞庫…',
      '正在更新词库…': '正在更新詞庫…',
      '下载／更新词库': '下載／更新詞庫',
      '导入 JSON': '匯入 JSON',
      '导入词库 JSON': '匯入詞庫 JSON',
      '尚未加载词库，可下载或导入词库 JSON。': '尚未載入詞庫，可下載或匯入詞庫 JSON。',
      '语言已保存，正在同步标签词库…': '語言已儲存，正在同步標籤詞庫…',
      '语言已保存，标签词库已同步。': '語言已儲存，標籤詞庫已同步。',
      '语言已保存，词库同步失败，可稍后手动更新。': '語言已儲存，詞庫同步失敗，可稍後手動更新。',
      'EhTagTranslation 数据来源': 'EhTagTranslation 資料來源',
      '我的标签': '我的標籤',
      '打开站点标签设置': '開啟站點標籤設定',
      '登录会话': '登入工作階段',
      '用户管理': '使用者管理',
      '应用访问密码': '應用程式存取密碼',
      '新密码（6 位数字）': '新密碼（6 位數字）',
      '修改密码': '修改密碼',
      '锁定应用': '鎖定應用程式',
      '首次使用': '首次使用',
      '设置访问密码（6 位数字）': '設定存取密碼（6 位數字）',
      '访问密码': '存取密碼',
      '保存并进入': '儲存並進入',
      '进入': '進入',
      '此密码保护本应用（包括你绑定的 EH 账号），请妥善保管。': '此密碼保護本應用程式（包含你綁定的 EH 帳號），請妥善保管。',
      '确认操作': '確認操作',
      '确定': '確定',
      '取消': '取消',
      '显示密码': '顯示密碼',
      '隐藏密码': '隱藏密碼',
      '版本兼容性警告': '版本相容性警告',
      '退出软件': '退出軟體',
      '无视风险，继续访问': '無視風險，繼續存取',
      '登录 18comic (JM)': '登入 18comic (JM)',
      '线路与 CDN 设置': '線路與 CDN 設定',
      '刷新官方线路': '重新整理官方線路',
      '刷新中…': '重新整理中…',
      '自动保持连接': '自動保持連線',
      '立即测速优选': '立即測速優選',
      '保存线路与 CDN': '儲存線路與 CDN',
      '自动（服务器推荐图床）': '自動（伺服器推薦圖床）',
      '主线路直连（不使用 CDN）': '主線路直連（不使用 CDN）',
      '自定义 CDN 域名…': '自訂 CDN 網域…',
      '自定义 API 域名…': '自訂 API 網域…',
      '应用筛选': '套用篩選',
      '重置': '重設',
      '全选': '全選',
      '反选': '反選',
      '检查状态': '檢查狀態',
      '刷新 EX Cookie': '重新整理 EX Cookie',
      '退出登录': '登出',
      '已自动映射搜索标签': '已自動對應搜尋標籤',
      '已自动映射搜索标签，并忽略不兼容条件': '已自動對應搜尋標籤，並忽略不相容條件',
      '窗口与托盘': '視窗與系統匣',
      '关闭窗口动作': '關閉視窗動作',
      '选择关闭窗口时的动作。最小化到托盘后将自动锁定程序，重新打开需输入密码。': '選擇關閉視窗時的動作。最小化至系統匣後將自動鎖定程式，重新開啟需輸入密碼。',
      '退出程序': '結束程式',
      '关闭窗口时直接停止服务并退出': '關閉視窗時直接停止服務並結束',
      '最小化到托盘': '最小化至系統匣',
      '隐藏到系统托盘并自动锁定程序': '隱藏至系統匣並自動鎖定程式',
      '正在保存设置…': '正在儲存設定…',
      '设置已保存。': '設定已儲存。',
      '全部折叠': '全部摺疊',
      '全部展开': '全部展開',
    },
    en: {
      '欢迎': 'Welcome',
      '欢迎使用 EH Web': 'Welcome to EH Web',
      '选择界面语言，稍后也可以在管理中更改。': 'Choose your language. You can change it later in Admin.',
      '设置进度': 'Setup progress',
      '开始设置': 'Get started',
      '下一步': 'Next',
      '跳过': 'Skip',
      '完成设置': 'Finish',
      '保存并继续': 'Save and continue',
      '管理员密码': 'Admin passcode',
      '设置管理员密码': 'Set an admin passcode',
      '使用 6 位数字保护应用和已绑定的平台账号。': 'Use six digits to protect the app and your connected accounts.',
      '确认密码': 'Confirm passcode',
      '两次输入的密码不一致': 'Passcodes do not match.',
      '请输入 6 位数字': 'Enter six digits',
      '外部访问': 'External access',
      '默认仅限本机使用。只在可信网络中允许其他设备访问。': 'Access is local by default. Only allow other devices on a trusted network.',
      '允许其他设备访问': 'Allow access from other devices',
      '访问端口': 'Port',
      '访问协议': 'Protocol',
      'HTTP（局域网）': 'HTTP (LAN)',
      '远程访问已关闭': 'Remote access is off',
      '正在检查访问状态…': 'Checking access…',
      '请在服务所在电脑的本机页面修改访问设置。': 'Change access settings on the host computer.',
      'SSL 设置': 'SSL settings',
      '使用 HTTPS 加密连接。没有证书可以稍后设置。': 'Encrypt connections with HTTPS. You can add a certificate later.',
      '启用时上传站点证书和私钥，可附加一个中间证书链文件。': 'Upload a site certificate and private key. The intermediate chain is optional.',
      '已保存证书和私钥。留空可继续使用现有证书。': 'Leave blank to keep the existing certificate and private key.',
      '请同时上传站点证书和私钥。': 'Upload both the certificate and private key.',
      '普通用户': 'Users',
      '添加普通用户': 'Add users',
      '为每位用户设置独立密码。保存后可以继续添加。': 'Give each user a separate password. Save one account to add another.',
      '添加账号': 'Add account',
      '暂无普通用户': 'No users yet',
      '备注名': 'Display name',
      '密码': 'Password',
      '更改密码': 'Change password',
      '删除账号': 'Delete account',
      '账号已添加': 'Account added',
      '平台账号': 'Site accounts',
      '使用 E-Hentai 账号登录，应用会自动检查 ExHentai 权限。': 'Sign in with E-Hentai. We’ll check for ExHentai access automatically.',
      '使用账号设置中生成的 API Key 登录。': 'Sign in with an API key from your account settings.',
      '登录后可同步收藏和浏览历史。': 'Sign in to sync favorites and browsing history.',
      '登录并继续': 'Sign in and continue',
      'Web 登录': 'Web sign-in',
      '生成 API Key': 'Generate an API key',
      '用户名': 'Username',
      '账号已连接': 'Account connected',
      '选择外观': 'Choose a theme',
      '选择主题即可预览并保存。': 'Select a theme to preview and save it.',
      '识别剪贴板': 'Scan clipboard',
      '粘贴链接或车号': 'Paste links or JM IDs',
      '未识别到链接或车号': 'No links or JM IDs found',
      '链接过多，请分批粘贴': 'Too many links. Paste in smaller batches.',
      '跳到主要内容': 'Skip to main content',
      '首页': 'Home',
      '热门': 'Popular',
      '每周': 'Weekly',
      '订阅': 'Watched',
      '推荐': 'Featured',
      '随机': 'Random',
      '收藏': 'Favorites',
      '历史': 'History',
      '下载': 'Downloads',
      '管理': 'Admin',
      '账号': 'Account',
      '关于': 'About',
      '搜索指引': 'Search Guide',
      '展开导航': 'Open navigation',
      '折叠导航': 'Close navigation',
      '主导航': 'Primary navigation',
      '站点': 'Site',
      '搜索': 'Search',
      '标题或中文标签': 'Title or tags',
      '清除搜索': 'Clear search',
      '分类与筛选': 'Filters',
      '当前为卡片，切换到列表': 'Card view — switch to list',
      '当前为列表，切换到卡片': 'List view — switch to cards',
      '加载中': 'Loading',
      '重试': 'Retry',
      '没有结果': 'No results',
      '正在加载下一页…': 'Loading next page…',
      '已加载全部内容': 'All items loaded',
      '全部收藏': 'All Favorites',
      '收藏夹': 'Favorite Folder',
      '每周期数': 'Weekly Issue',
      '排序': 'Sort',
      '分类': 'Category',
      '上传者': 'Uploader',
      '评分': 'Rating',
      '选择评分': 'Choose a rating',
      '加载更多评论': 'Load more comments',
      '返回': 'Back',
      '返回画廊': 'Back to gallery',
      '开始阅读': 'Start Reading',
      '阅读': 'Read',
      '下载失效': 'Download Invalid',
      '♡ 收藏': '♡ Favorite',
      '♥ 已收藏': '♥ Favorited',
      '原网页': 'Source Page',
      '分享': 'Share',
      '缩略图': 'Thumbnails',
      '暂无评论': 'No comments',
      '暂无缩略图': 'No thumbnails',
      'SSL设置': 'SSL Settings',
      'HTTP 自动跳转到 HTTPS': 'Redirect HTTP to HTTPS',
      '限制登录会话有效期': 'Limit session lifetime',
      '有效期（分钟）': 'Lifetime (minutes)',
      '保存会话设置': 'Save session settings',
      '会话设置已保存': 'Session settings saved',
      '未限制有效期': 'No session deadline',
      '从登录时开始计时。缩短有效期会同时限制已有会话的剩余时间，延长或关闭限制从下次登录生效。': 'Time starts at sign-in. Shorter limits also cap time remaining on existing sessions. Longer limits and disabling the limit take effect at the next sign-in.',
      '启用 SSL': 'Enable SSL',
      '应用 SSL 设置': 'Apply SSL Settings',
      '正在应用 SSL 设置…': 'Applying SSL settings…',
      '外部访问地址': 'External URL',
      'EH Web HTTPS 监听端口': 'EH Web HTTPS Port',
      '通过同机 Nginx 反向代理': 'Use Nginx on this host',
      '站点证书（PEM）': 'Site certificate (PEM)',
      '私钥（PEM）': 'Private key (PEM)',
      '中间证书链（可选）': 'Intermediate chain (optional)',
      '分享链接管理': 'Manage Share Links',
      '复制链接': 'Copy links',
      '重置链接': 'Reset links',
      '暂无分享链接': 'No share links',
      '分享链接已复制': 'Share links copied',
      '章节列表': 'Chapters',
      '缩略图分页': 'Thumbnail Pages',
      '‹ 上一页': '‹ Prev',
      '下一页 ›': 'Next ›',
      '评论': 'Comments',
      '收藏到': 'Add to Favorites',
      '备注': 'Note',
      '保存': 'Save',
      '取消收藏': 'Unfavorite',
      '关闭': 'Close',
      '封面': 'Cover',
      '首页预览': 'Cover Preview',
      '本地下载': 'Local Download',
      '全宽': 'Full Width',
      '阅读宽度': 'Reader Width',
      '跳转页码': 'Jump to Page',
      '选择页码': 'Select Page',
      '页面导航': 'Page Navigation',
      '暂无下载任务。': 'No download tasks.',
      '下载功能已停用。': 'Downloads are disabled.',
      '暂停': 'Pause',
      '继续下载': 'Resume',
      '重新下载': 'Redownload',
      '删除记录': 'Remove',
      '待下载': 'Queued',
      '下载中': 'Downloading',
      '正在暂停': 'Pausing',
      '已暂停': 'Paused',
      '下载失败': 'Failed',
      '已完成': 'Completed',
      '已下载': 'Downloaded',
      '当前站点暂无阅读记录。': 'No reading history for this site.',
      '继续阅读': 'Continue',
      '移除': 'Remove',
      '关于 EH Web': 'About EH Web',
      '用于浏览 E-Hentai 和 ExHentai 的自托管网页服务，提供 Windows 桌面应用。': 'Self-hosted web reader for E-Hentai, ExHentai, nhentai, and 18comic with a Windows desktop app.',
      '点击示例可直接搜索。中文标签可搭配命名空间，例如「语言:汉语」。': 'Click any example to search directly. Supports namespaces and translated tags.',
      'EHWiki 完整搜索语法': 'Full EHWiki Search Syntax',
      '站点账号': 'Site Accounts',
      '站点账号切换': 'Switch Site Account',
      '网络与站点': 'Network & Site',
      'HTTP 代理（留空为直连）': 'HTTP Proxy (blank for direct)',
      '默认站点': 'Default Site',
      '保存设置': 'Save Settings',
      '远程访问': 'Remote Access',
      '下载设置': 'Download Settings',
      '启用下载': 'Enable downloads',
      '下载位置': 'Download Directory',
      '并发下载数量（1–50 张）': 'Concurrent Downloads (1–50)',
      '下载图片解析度': 'Download Image Resolution',
      '以升序下载': 'Download in ascending order',
      '选择文件夹': 'Choose Folder',
      '保存下载设置': 'Save Download Settings',
      '下载设置已保存。': 'Download settings saved.',
      '正在读取设置…': 'Loading settings…',
      '每个画廊会保存为独立文件夹，页码从 1 开始。': 'Each gallery is saved in its own folder starting from page 1.',
      '请在运行服务的电脑上设置下载位置。': 'Configure the download directory on the host computer.',
      '外观': 'Appearance',
      '选择主题': 'Select Theme',
      '跟随系统': 'System',
      '跟随站点': 'Match Site',
      '现代浅色 / 现代深色': 'Modern Light / Dark',
      'EH / EX / NH / JM 经典': 'EH / EX / NH / JM Classic',
      '经典浅色': 'Classic Light',
      '经典深色': 'Classic Dark',
      'NH 经典': 'NH Classic',
      'JM 经典': 'JM Classic',
      '现代浅色': 'Modern Light',
      '现代深色': 'Modern Dark',
      '纯黑': 'Pure Black',
      '正在保存主题…': 'Saving theme…',
      '主题已保存。': 'Theme saved.',
      '语言': 'Language',
      '界面语言': 'Interface Language',
      '选择语言': 'Select Language',
      '正在保存语言…': 'Saving language…',
      '语言已保存。': 'Language saved.',
      '阅读设置': 'Reader Settings',
      '预加载图片（0–100 页，0 为关闭）': 'Preload Pages (0–100, 0 = off)',
      '阅读图片解析度': 'Reader Image Resolution',
      '自动（站点分辨率）': 'Auto (Site Resolution)',
      '保存阅读设置': 'Save Reader Settings',
      '阅读设置已保存。': 'Reader settings saved.',
      '图片缓存': 'Image Cache',
      '当前缓存占用': 'Cache Usage',
      '缓存大小上限（MB，默认 128，0 为关闭）': 'Cache Size Limit (MB, default 128, 0 = off)',
      '保存缓存设置': 'Save Cache Settings',
      '清除缓存': 'Clear Cache',
      '缓存设置已保存。': 'Cache settings saved.',
      '确定清除全部本地图片缓存？': 'Clear all locally cached images?',
      '已清除全部图片缓存。': 'All cached images cleared.',
      '已清除全部图片缓存': 'All cached images cleared',
      '下载已完成，已切换至本地缓存模式': 'Download complete — switched to local cache mode',
      '历史记录': 'History Settings',
      '浏览记录（0–2000，0 为关闭并清空）': 'Browsing History Limit (0–2000, 0 = off)',
      '搜索记录（1–10 条）': 'Search History Limit (1–10)',
      '保存历史设置': 'Save History Settings',
      '清除搜索记录': 'Clear Search History',
      '中文标签词库': 'Tag Translation Dictionary',
      '标签词库': 'Tag Dictionary',
      '词库来源': 'Tag Source',
      'EhPanda-Team（自动匹配语言）': 'EhPanda-Team (Auto-match Language)',
      'EhPanda-Team 数据来源': 'EhPanda-Team Source',
      '正在检查词库…': 'Checking dictionary…',
      '正在更新词库…': 'Updating dictionary…',
      '下载／更新词库': 'Download / Update',
      '导入 JSON': 'Import JSON',
      '导入词库 JSON': 'Import Tag Dictionary JSON',
      '尚未加载词库，可下载或导入词库 JSON。': 'No dictionary loaded yet. Download or import a JSON file.',
      '语言已保存，正在同步标签词库…': 'Language saved, syncing tag dictionary…',
      '语言已保存，标签词库已同步。': 'Language saved and tag dictionary synced.',
      '语言已保存，词库同步失败，可稍后手动更新。': 'Language saved, but dictionary sync failed. You can update it manually later.',
      'EhTagTranslation 数据来源': 'EhTagTranslation Source',
      '我的标签': 'My Tags',
      '打开站点标签设置': 'Open Site Tag Settings',
      '登录会话': 'Sessions',
      '用户管理': 'User Management',
      '应用访问密码': 'App Passcode',
      '新密码（6 位数字）': 'New Passcode (6 digits)',
      '修改密码': 'Change Passcode',
      '锁定应用': 'Lock App',
      '首次使用': 'First-Time Setup',
      '设置访问密码（6 位数字）': 'Set Passcode (6 digits)',
      '访问密码': 'Passcode',
      '保存并进入': 'Save & Enter',
      '进入': 'Sign In',
      '此密码保护本应用（包括你绑定的 EH 账号），请妥善保管。': 'This passcode protects this app and your connected accounts.',
      '确认操作': 'Confirm',
      '确定': 'Confirm',
      '取消': 'Cancel',
      '显示密码': 'Show password',
      '隐藏密码': 'Hide password',
      '版本兼容性警告': 'Version Compatibility Warning',
      '退出软件': 'Exit App',
      '无视风险，继续访问': 'Ignore risk and continue',
      '登录 18comic (JM)': 'Sign in to 18comic (JM)',
      '线路与 CDN 设置': 'API Line & CDN Settings',
      '刷新官方线路': 'Refresh Official Lines',
      '刷新中…': 'Refreshing…',
      '自动保持连接': 'Auto Keep-Alive',
      '立即测速优选': 'Test & Select Fastest',
      '保存线路与 CDN': 'Save Line & CDN',
      '自动（服务器推荐图床）': 'Auto (Recommended CDN)',
      '主线路直连（不使用 CDN）': 'Direct Main Line (No CDN)',
      '自定义 CDN 域名…': 'Custom CDN Domain…',
      '自定义 API 域名…': 'Custom API Domain…',
      '应用筛选': 'Apply Filters',
      '重置': 'Reset',
      '全选': 'Select All',
      '反选': 'Invert',
      '检查状态': 'Check Status',
      '刷新 EX Cookie': 'Refresh EX Cookie',
      '退出登录': 'Sign Out',
      '已自动映射搜索标签': 'Search tags mapped automatically',
      '已自动映射搜索标签，并忽略不兼容条件': 'Search tags mapped; incompatible filters ignored',
      '窗口与托盘': 'Window & System Tray',
      '关闭窗口动作': 'Window Close Action',
      '选择关闭窗口时的动作。最小化到托盘后将自动锁定程序，重新打开需输入密码。': 'Choose what happens when closing the window. Minimizing to the system tray automatically locks the app.',
      '退出程序': 'Exit App',
      '关闭窗口时直接停止服务并退出': 'Stop the local server and quit immediately',
      '最小化到托盘': 'Minimize to Tray',
      '隐藏到系统托盘并自动锁定程序': 'Hide to system tray and automatically lock the app',
      '正在保存设置…': 'Saving settings…',
      '设置已保存。': 'Settings saved.',
      '全部折叠': 'Collapse All',
      '全部展开': 'Expand All',
    },
  };

  const PATTERNS = {
    'zh-TW': [
      [/^(\d+)个粘贴链接$/, '$1 個貼上連結'],
      [/^继续 (\d+)页$/, '繼續 $1 頁'],
      [/^评论 \((\d+)\)$/, '評論 ($1)'],
      [/^第 (\d+) \/ (\d+) 页(.*)$/, '第 $1 / $2 頁$3'],
      [/^第 (\d+) 页$/, '第 $1 頁'],
      [/^第 (\d+) 页：(.*)$/, '第 $1 頁：$2'],
      [/^第 (\d+) 页 · 下载中，完成后自动加载…$/, '第 $1 頁 · 下載中，完成後自動載入…'],
      [/^(\d+) 像素宽$/, '$1 像素寬'],
      [/^版本 (v[\d.]+)$/, '版本 $1'],
      [/^标签：(.*)$/, '標籤：$1'],
      [/^出错了：(.*)$/, '發生錯誤：$1'],
      [/^下载任务：(.*)$/, (_, s) => `下載任務：${translateText(s, 'zh-TW')}`],
      [/^已重新开始下载（覆盖原文件）：(.*)$/, (_, s) => `已重新開始下載（覆蓋原檔案）：${translateText(s, 'zh-TW')}`],
      [/^已加载 ([\d,]+) 个标签(.*)$/, '已載入 $1 個標籤$2'],
      [/^该数据库曾通过 (.+) 版本的 Eh web 打开，强制继续可能会导致功能缺失或数据库错误，建议您下载最新版本$/,
        '該資料庫曾透過 $1 版本的 Eh web 開啟，強制繼續可能會導致功能缺失或資料庫錯誤，建議您下載最新版本'],
    ],
    en: [
      [/^(\d+)个粘贴链接$/, (_, count) => count + (count === '1' ? ' pasted link' : ' pasted links')],
      [/^继续 (\d+)页$/, 'Continue p.$1'],
      [/^评论 \((\d+)\)$/, 'Comments ($1)'],
      [/^第 (\d+) \/ (\d+) 页(.*)$/, 'Page $1 / $2$3'],
      [/^第 (\d+) 页$/, 'Page $1'],
      [/^第 (\d+) 页：(.*)$/, 'Page $1: $2'],
      [/^第 (\d+) 页 · 下载中，完成后自动加载…$/, 'Page $1 · Downloading, will load automatically…'],
      [/^(\d+) 像素宽$/, '$1 px wide'],
      [/^版本 (v[\d.]+)$/, 'Version $1'],
      [/^标签：(.*)$/, 'Tag: $1'],
      [/^出错了：(.*)$/, 'Error: $1'],
      [/^下载任务：(.*)$/, (_, s) => `Download: ${translateText(s, 'en')}`],
      [/^已重新开始下载（覆盖原文件）：(.*)$/, (_, s) => `Redownloading (overwrite): ${translateText(s, 'en')}`],
      [/^已加载 ([\d,]+) 个标签(.*)$/, 'Loaded $1 tags$2'],
      [/^该数据库曾通过 (.+) 版本的 Eh web 打开，强制继续可能会导致功能缺失或数据库错误，建议您下载最新版本$/,
        'This database was previously opened with Eh web v$1. Continuing anyway may cause missing features or database errors. Please download the latest version.'],
    ],
  };

  function cached(key) {
    try { return localStorage.getItem(key); } catch { return null; }
  }
  function remember(key, value) {
    try { localStorage.setItem(key, value); } catch { /* ignore */ }
  }

  let current = validCodes.includes(root.dataset.savedLang) ? root.dataset.savedLang
    : validCodes.includes(cached('ehLang')) ? cached('ehLang') : 'zh-CN';
  let saved = current;

  const textOriginals = new WeakMap();
  const attrOriginals = new WeakMap();
  const ATTRS = ['placeholder', 'title', 'aria-label'];
  const SKIP_SELECTOR = '.card .title, .list-uploader, .gallery-head h1, .gallery-head h2, .comment p, .comment .head, .history-info a, .tags .list a, code, pre, script, style';

  function translateText(raw, lang = current) {
    if (!raw || lang === 'zh-CN') return raw;
    const trimmed = raw.trim();
    if (!trimmed) return raw;
    const lead = raw.slice(0, raw.indexOf(trimmed));
    const trail = raw.slice(lead.length + trimmed.length);
    const dict = DICT[lang];
    if (dict && Object.prototype.hasOwnProperty.call(dict, trimmed)) {
      return lead + dict[trimmed] + trail;
    }
    const rules = PATTERNS[lang];
    if (rules) {
      for (const [re, rep] of rules) {
        if (re.test(trimmed)) return lead + trimmed.replace(re, rep) + trail;
      }
    }
    return raw;
  }

  let translating = false;

  function shouldSkipElement(el) {
    if (!el || el.nodeType !== 1) return false;
    if (el.closest?.('[data-no-i18n]')) return true;
    return Boolean(el.matches?.(SKIP_SELECTOR) || el.closest?.(SKIP_SELECTOR));
  }

  function translateNode(node) {
    if (!node) return;
    if (node.nodeType === 3) {
      const parent = node.parentElement;
      if (!parent || shouldSkipElement(parent)) return;
      const orig = textOriginals.has(node) ? textOriginals.get(node) : node.nodeValue;
      const next = translateText(orig, current);
      if (next !== orig) textOriginals.set(node, orig);
      if (node.nodeValue !== next) node.nodeValue = next;
      return;
    }
    if (node.nodeType !== 1) return;
    const el = node;
    if (el.matches?.('script, style, [data-no-i18n]')) return;
    let map = attrOriginals.get(el);
    for (const attr of ATTRS) {
      if (!el.hasAttribute(attr)) continue;
      if (!map) { map = {}; attrOriginals.set(el, map); }
      const orig = Object.prototype.hasOwnProperty.call(map, attr) ? map[attr] : el.getAttribute(attr);
      const next = translateText(orig, current);
      if (next !== orig) map[attr] = orig;
      if (el.getAttribute(attr) !== next) el.setAttribute(attr, next);
    }
    if (shouldSkipElement(el)) return;
    for (const child of el.childNodes) translateNode(child);
  }

  function translateTree(target = document.body) {
    if (!target || translating) return;
    translating = true;
    try {
      translateNode(target);
    } finally {
      translating = false;
    }
  }

  function apply() {
    root.lang = current;
    root.dataset.lang = current;
    if (document.body) {
      translateTree(document.body);
      requestAnimationFrame(() => window.syncNavIndicator?.(false));
    }
  }

  function setLanguage(code, persist = false) {
    current = validCodes.includes(code) ? code : 'zh-CN';
    remember('ehLang', current);
    if (persist) saved = current;
    apply();
  }

  function confirm(code) {
    saved = validCodes.includes(code) ? code : 'zh-CN';
    remember('ehLang', saved);
  }

  const observer = new MutationObserver((mutations) => {
    if (translating || current === 'zh-CN') return;
    translating = true;
    try {
      for (const m of mutations) {
        if (m.type === 'characterData') {
          // A translation also queues a characterData mutation. Keep its source for later switches.
          const source = textOriginals.get(m.target);
          if (source && m.target.nodeValue === translateText(source, current)) continue;
          textOriginals.delete(m.target);
          translateNode(m.target);
        } else if (m.type === 'childList') {
          for (const node of m.addedNodes) translateNode(node);
        }
      }
    } finally {
      translating = false;
    }
  });

  function startObserver() {
    if (!document.body) return;
    translateTree(document.body);
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
  }

  root.lang = current;
  root.dataset.lang = current;
  if (validCodes.includes(root.dataset.savedLang)) remember('ehLang', current);
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', startObserver, { once: true });
  } else {
    startObserver();
  }

  return {
    languages,
    setLanguage,
    confirm,
    translateTree,
    t: (text) => translateText(text, current),
    get current() { return current; },
    get saved() { return saved; },
  };
})();
