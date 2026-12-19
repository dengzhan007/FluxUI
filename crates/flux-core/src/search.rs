//! Zero-dependency cross-platform ROM search with Chinese Pinyin initials,
//! ASCII word acronyms, and multi-token relevance scoring.

/// Compact Pinyin initial table covering high-frequency CJK characters
/// commonly appearing in Chinese retro game titles and everyday labels.
const PINYIN_GROUPS: &[(char, &str)] = &[
    (
        'a',
        "阿啊埃挨哎唉哀皑癌蔼矮艾碍爱隘鞍氨安俺按暗岸胺案肮昂盎凹敖熬翱袄傲奥懊澳",
    ),
    (
        'b',
        "芭捌扒叭吧笆八疤巴拔跋靶把耙坝霸罢爸白柏百摆佰败拜稗斑班搬扳般颁板版扮拌伴瓣半办绊邦帮梆榜膀绑棒磅蚌镑傍谤苞胞包褒剥薄雹保堡饱宝抱报暴豹鲍爆杯碑悲卑北辈背贝钡倍狈备惫焙被奔苯本笨崩绷甭泵蹦迸逼鼻比鄙笔彼碧蓖蔽毕毙毖币庇痹闭敝弊必辟壁臂避陛鞭边编贬扁便变卞辨辩辫遍标彪膘表鳖憋别瘪彬斌濒滨宾摈兵冰柄丙秉饼炳病并玻菠播拨钵波博勃搏铂箔伯帛舶脖膊渤泊驳捕卜哺补埠不布步簿部怖",
    ),
    (
        'c',
        "擦猜裁材才财睬踩采彩菜蔡餐参蚕残惭惨灿苍舱仓沧藏操糙槽曹草厕策侧册测层蹭插叉茬茶查碴搽察岔差诧拆柴豺搀掺蝉馋谗缠铲产阐颤昌猖场尝常长偿肠厂敞畅唱倡超抄钞朝嘲潮巢吵炒车扯撤掣彻澈郴臣辰尘晨忱沉陈趁衬撑称城橙成呈乘程惩澄诚承逞骋秤吃痴持匙池迟弛驰耻齿侈尺赤翅斥炽充冲虫崇宠抽酬畴踌稠愁筹仇绸瞅丑臭初出橱厨躇锄雏滁除楚础储矗搐触处揣川穿椽传船喘串疮窗幢床闯创吹炊捶锤垂春椿醇唇淳纯蠢戳绰疵茨磁雌辞慈瓷词此刺赐次聪葱囱匆从丛凑粗醋簇促蹿篡窜摧崔催脆瘁粹淬翠村存寸磋撮搓措挫错",
    ),
    (
        'd',
        "搭达答瘩打大呆歹傣戴带殆代贷袋待逮怠耽担丹单郸掸胆旦氮但惮淡诞弹蛋当挡党荡档刀捣蹈倒岛祷导到稻悼道盗德得的蹬灯登等瞪凳邓堤低滴迪敌笛狄涤翟嫡抵底地蒂第帝弟递缔颠掂滇碘点典靛垫电佃甸店惦奠淀殿碉叼雕凋刁掉吊钓调跌爹碟蝶迭谍叠丁盯叮钉顶鼎锭定订丢东冬董懂动栋侗恫冻洞兜抖斗陡豆逗痘都督毒犊独读堵睹赌杜镀肚度渡妒端短锻段断缎堆兑队对墩吨蹲敦顿囤钝盾遁掇哆多夺垛躲朵跺舵剁惰堕",
    ),
    (
        'e',
        "蛾峨鹅俄额讹娥恶厄扼遏鄂饿恩而儿耳尔饵洱二贰",
    ),
    (
        'f',
        "发罚筏伐乏阀法珐藩帆番翻樊矾钒繁凡烦反返范贩犯饭泛坊芳方肪房防妨仿访纺放菲非啡飞肥匪诽吠肺废沸费芬酚吩氛分纷坟焚汾粉奋份忿愤粪丰封枫蜂峰锋风疯烽逢冯缝讽奉凤佛否夫敷肤孵扶拂辐幅氟符伏俘服浮涪福袱弗甫抚辅俯釜斧脯腑府腐赴副覆赋复傅付阜父腹负富讣附妇缚咐",
    ),
    (
        'g',
        "噶嘎该改概钙盖溉干甘杆柑竿肝赶感秆敢赣冈刚钢缸肛纲岗港杠篙皋高膏羔糕搞镐稿告哥歌搁戈鸽胳疙割革葛格蛤阁隔铬个各给根跟耕更庚羹埂耿梗工攻功恭龚供躬公宫弓巩汞拱贡共钩勾沟苟狗垢构购够辜菇咕箍估沽孤姑鼓古蛊骨谷股故顾固雇刮瓜剐寡挂褂乖拐怪棺关官冠观管馆罐惯灌贯光广逛瑰规圭硅归龟闺轨鬼诡癸桂柜跪贵刽辊滚棍锅郭国果裹过",
    ),
    (
        'h',
        "哈骸孩海氦亥害骇酣憨邯韩含涵寒函喊罕翰撼捍旱憾悍焊汗汉夯杭航壕嚎豪毫郝好耗号浩呵喝荷菏核禾和何合盒貉阂河涸赫褐鹤贺嘿黑痕很狠恨哼亨横衡恒轰哄烘虹鸿洪宏弘红喉侯猴吼厚候后呼乎忽瑚壶葫胡蝴狐糊湖弧虎唬护互沪户花哗华猾滑画划化话槐徊怀淮坏欢环桓还缓换患唤痪豢焕涣宦幻荒慌黄磺蝗簧皇凰惶煌晃幌恍谎灰挥辉徽恢蛔回毁悔慧卉惠晦贿秽会烩汇讳诲绘荤昏婚魂浑混豁活伙火获或惑霍货祸",
    ),
    (
        'j',
        "击圾基机畸稽积箕肌饥迹激讥鸡姬绩缉吉极棘辑籍集及急疾汲即嫉级挤几脊己蓟技冀季伎祭剂悸济寄寂计记既忌际妓继纪嘉枷夹佳家加荚颊贾甲钾假稼价架驾嫁歼监坚尖笺间煎兼肩艰奸缄茧检柬碱硷拣捡简俭剪减荐槛鉴践贱见键箭件健舰剑饯渐溅涧建僵姜将浆江疆蒋桨奖讲匠酱降蕉椒礁焦胶交郊浇骄娇嚼搅铰矫侥脚狡角饺缴绞剿教酵轿较叫窖揭接皆秸街阶截劫节桔杰捷睫竭洁结解姐戒藉芥界借介疥诫届巾筋斤金今津襟紧锦仅谨进靳晋禁近烬浸尽劲荆兢茎睛晶鲸京惊精粳经井警景颈静境敬镜径痉靖竟竞净炯窘揪究纠玖韭久灸九酒厩救旧臼舅咎就疚鞠拘狙疽居驹菊局咀矩举沮聚拒据巨具距踞锯俱句惧炬剧捐鹃娟倦眷卷绢撅攫抉掘倔爵觉决诀绝均菌钧军君峻俊竣浚郡骏",
    ),
    (
        'k',
        "喀咖卡咯开揩楷凯慨刊堪勘坎砍看康慷糠扛抗亢炕考拷烤靠坷苛柯棵磕颗科壳咳可渴克刻客课肯啃垦恳坑吭空恐孔控抠口扣寇枯哭窟苦酷库裤夸垮挎跨胯块筷侩快宽款匡筐狂框矿眶旷况亏盔岿窥葵奎魁傀馈愧溃坤昆捆困括扩廓阔",
    ),
    (
        'l',
        "垃拉喇蜡腊辣啦莱来赖蓝婪栏拦篮阑兰澜谰揽览懒缆烂滥琅榔狼廊郎朗浪捞劳牢老佬姥酪烙涝勒乐雷镭蕾磊累儡垒擂肋类泪棱楞冷厘梨犁黎篱狸离漓理李里鲤礼莉荔吏栗丽厉励砾历利俐例俐痢立粒沥隶力璃哩俩联莲连镰廉怜涟帘敛脸链恋炼练粮凉梁粱良两辆量晾亮谅撩聊僚疗燎寥辽潦了撂镣廖料列裂烈劣猎琳林磷霖临邻鳞淋凛赁吝拎玲菱零龄铃伶羚凌灵陵岭领另令溜琉榴硫馏留刘瘤流柳六龙聋咙笼窿隆垄拢陇楼娄搂篓漏陋芦卢颅庐炉掳卤虏鲁麓碌露路赂鹿潞禄录陆戮驴吕铝侣旅履屡缕虑氯律率滤绿峦挛孪滦卵乱掠略抡轮伦仑沦纶论萝螺罗逻锣箩骡裸落洛骆络",
    ),
    (
        'm',
        "妈麻玛码蚂马骂嘛吗埋买麦卖迈脉瞒馒蛮满蔓曼慢漫谩芒茫盲氓忙莽猫茅锚毛矛铆卯茂冒帽貌贸么玫枚梅酶霉煤没眉媒镁每美昧寐妹媚门闷们萌蒙檬盟锰猛梦孟眯醚靡糜迷谜弥米秘觅泌蜜密幂棉眠绵冕免勉娩缅面苗描瞄藐秒渺庙妙蔑灭民抿皿敏悯闽明螟鸣铭名命谬摸摹蘑模膜磨摩魔抹末莫墨默沫漠寞陌谋牟某拇牡亩姆母墓暮幕募慕木目睦牧穆",
    ),
    (
        'n',
        "拿哪呐钠那娜纳氖乃奶耐奈南男难囊挠脑恼闹淖呢馁内嫩能妮霓倪泥尼拟你匿腻逆溺蔫拈年碾撵捻念娘酿鸟尿捏聂孽啮镊镍涅您柠狞凝宁拧泞牛扭钮纽脓浓农弄奴努怒女暖虐疟挪懦糯诺",
    ),
    (
        'o',
        "哦欧鸥殴藕呕偶沤",
    ),
    (
        'p',
        "啪趴爬帕怕琶拍排牌徘湃派攀潘盘磐盼畔判叛乓庞旁耪胖抛咆刨炮袍跑泡呸胚培裴赔陪配佩沛喷盆砰抨烹澎彭蓬棚硼篷膨朋鹏捧碰坯砒霹批披劈琵毗啤脾疲皮匹痞僻屁譬篇偏片骗飘漂瓢票撇瞥拼频贫品聘乒坪苹萍平凭瓶评屏坡泼颇婆破魄迫粕剖扑铺仆莆葡菩蒲埔朴圃普浦谱曝瀑",
    ),
    (
        'q',
        "期欺栖戚妻七凄漆柒沏其棋奇歧畦崎脐齐旗祈祁骑起岂乞企启契砌器气迄弃汽泣讫掐恰洽牵扦钎铅千迁签仟谦乾黔钱钳前潜遣浅谴堑嵌欠歉枪呛腔羌墙蔷强抢橇锹敲悄桥瞧乔侨巧鞘撬翘峭俏窍切茄且怯窃钦侵亲秦琴勤芹擒禽寝沁青轻氢倾卿清擎晴氰情顷请庆琼穷秋丘邱球求囚酋泅趋区蛆曲躯屈驱渠取娶龋趣去圈颧权醛泉全痊拳犬券劝缺炔瘸却鹊榷确雀裙群",
    ),
    (
        'r',
        "然燃冉染瓤壤攘嚷让饶扰绕惹热壬仁人忍韧任认刃妊纫扔仍日戎茸蓉荣融熔溶容绒冗揉柔肉茹蠕儒孺如辱乳汝入褥软阮蕊瑞锐闰润若弱",
    ),
    (
        's',
        "撒洒萨腮鳃塞赛三叁伞散桑嗓丧搔骚扫嫂瑟色涩森僧莎砂杀刹沙纱傻啥煞筛晒珊苫杉山删煽衫闪陕擅赡膳善汕扇缮墒伤商赏晌上尚裳梢捎稍烧芍勺韶少哨邵绍奢赊蛇舌舍赦摄射慑涉社设砷申呻伸身深娠绅神沈审婶甚肾慎渗声生甥牲升绳省盛剩胜圣师失狮施湿诗尸虱十石拾时什食蚀实识史矢使屎驶始式示士世柿事拭誓逝势是嗜噬适仕侍释饰氏市恃室视试收手首守寿授售受瘦兽蔬枢梳殊抒输叔舒淑疏书赎孰熟薯暑曙署蜀黍鼠属术述树束戍竖墅庶数漱恕刷耍摔衰甩帅栓拴霜双爽谁水睡税吮瞬顺舜说硕朔烁斯撕嘶思私司丝死肆寺嗣四伺似饲巳松耸怂颂送宋讼诵搜艘擞嗽苏酥俗素速粟僳塑溯宿诉肃酸蒜算虽隋随绥髓碎岁穗遂隧祟孙损笋蓑梭唆缩琐索锁所",
    ),
    (
        't',
        "塌他它她塔獭挞蹋踏胎苔抬台泰酞太态汰坍摊贪瘫滩坛檀痰潭谭谈坦毯袒碳探叹炭汤塘搪堂棠膛唐糖倘躺淌趟烫掏涛滔绦萄桃逃淘陶讨套特藤腾疼誊梯剔踢锑提题蹄啼体替嚏惕涕剃屉天添填田甜恬舔腆挑条迢眺跳贴铁帖厅听烃汀廷停亭庭挺艇通桐酮瞳同铜彤童桶捅筒统痛偷投头透凸秃突图徒途涂屠土吐兔湍团推颓腿蜕褪退吞屯臀拖托脱鸵陀驮驼椭妥拓唾",
    ),
    (
        'w',
        "挖哇蛙洼娃瓦袜歪外豌弯湾玩顽丸烷完碗挽晚皖惋宛婉万腕汪王亡枉网往旺望忘妄威巍微危韦违桅围唯惟为潍维苇萎委伟伪尾纬未蔚味畏胃喂魏位渭谓尉慰卫瘟温蚊文闻纹吻稳紊问嗡翁瓮挝蜗涡窝我斡卧握沃巫呜钨乌污诬屋无芜梧吾吴毋武五捂午舞伍侮坞戊雾晤物勿务悟误",
    ),
    (
        'x',
        "昔熙析西硒矽晰嘻吸锡牺稀息希悉膝夕惜熄烯溪汐犀檄袭席习媳喜铣洗系隙戏细瞎虾匣霞辖暇峡侠狭下厦夏吓掀锨先仙鲜纤咸贤衔舷闲涎弦嫌显险现献县腺馅羡宪陷限线相厢镶香箱襄湘乡翔祥详想响享项巷橡像向象萧硝霄削哮嚣销消宵淆晓小孝校肖啸笑效楔些歇蝎鞋协挟携邪斜胁谐写械卸蟹懈泄泻谢屑薪芯锌欣辛新忻心信衅星腥猩惺兴刑型形邢行醒幸杏性姓兄凶胸匈汹雄熊休修羞朽嗅锈秀袖绣墟戌需虚嘘须徐许蓄酗叙旭序畜恤絮婿绪续轩喧宣悬旋玄选癣眩绚靴薛学穴雪血勋熏循旬询寻驯巡殉汛训讯逊迅",
    ),
    (
        'y',
        "压押鸦鸭呀丫芽牙蚜崖衙涯雅哑亚讶焉咽阉烟淹盐严研蜒岩延言颜阎炎沿奄掩眼衍演艳堰燕厌砚雁唁彦焰宴谚验殃央鸯秧杨扬佯疡羊洋阳氧仰痒养样漾邀腰妖瑶摇尧遥窑谣姚咬舀药要耀椰噎耶爷野冶也页掖业叶曳腋夜液一壹医揖铱依伊衣颐夷遗移仪胰疑沂宜姨彝椅蚁倚已乙矣以艺抑易邑屹亿役臆逸肄疫亦裔意毅忆义益溢诣议谊译异翼翌演绎茵荫因殷音阴姻吟银淫寅饮尹引隐印英樱婴鹰应缨莹萤营荧蝇迎赢盈影颖硬映哟拥佣臃痈庸雍踊蛹咏泳涌永恿勇用幽优悠忧尤由邮铀犹油游酉有友右佑釉诱又幼迂淤于盂榆虞愚舆余俞逾鱼愉渝渔隅予娱雨与屿禹宇语羽玉域芋郁吁遇喻峪御愈欲狱育誉浴寓裕预豫驭鸳渊冤元垣袁原援辕园员圆猿源缘远苑愿怨院曰约越跃钥岳粤月悦阅耘云郧匀陨允运蕴酝晕韵孕",
    ),
    (
        'z',
        "匝砸杂栽哉灾宰载再在咱攒暂赞赃脏葬遭糟凿藻枣早澡蚤躁噪造皂灶燥责择则泽贼怎增憎曾赠扎喳渣札轧铡闸眨栅榨咋炸诈摘斋宅窄债寨瞻毡詹粘沾盏斩辗崭展蘸栈占战站湛绽樟章彰漳张掌涨杖丈帐账仗胀瘴障招昭找沼赵照罩兆肇召遮折哲蛰辙者锗蔗这浙珍斟真甄砧臻贞针侦枕疹诊震振镇阵蒸挣睁征狰争怔整拯正政帧症郑证芝枝支吱知织脂汁之织职直植殖执值侄址指止趾只旨纸志挚掷至致置帜峙制智秩稚质炙痔滞治窒中盅忠钟衷终种肿重仲众舟周州洲诌粥轴肘帚咒皱宙昼骤珠株蛛朱猪诸诛逐竹烛煮拄瞩嘱主著柱助蛀贮铸筑住注祝驻抓爪拽专砖转撰赚篆桩庄装妆撞壮状椎锥追赘坠缀谆准捉拙卓桌琢茁酌啄着灼浊兹咨资姿滋淄孜紫仔籽滓子自渍字鬃棕踪宗综总纵邹走奏揍租足卒族祖诅阻组钻纂嘴醉最罪尊遵昨左佐柞做作坐座",
    ),
];

/// Extra common traditional/game-title Hanzi not in GB2312 Level 1.
const EXTRA_PINYIN_GROUPS: &[(char, &str)] = &[
    ('a', "奧愛暗"),
    ('b', "寶貝邊變標兵並"),
    ('c', "傳說車長場廠超塵稱誠齒衝蟲寵處創"),
    ('d', "島導電點東動鬥獨對奪"),
    ('e', "惡兒爾"),
    ('f', "發飛風鳳復"),
    ('g', "鋼高個國過鬼"),
    ('h', "漢號黑紅華畫歡還黃輝會魂火"),
    ('j', "機極記際劍將獎講節結界金進經驚鏡絕軍"),
    ('k', "開凱鎧空"),
    ('l', "藍樂雷離裡禮歷連聯獵靈龍樓陸錄亂羅"),
    ('m', "馬瑪買賣滿夢迷謎滅明鳴魔"),
    ('n', "難鳥"),
    ('o', "歐"),
    ('p', "盤破"),
    ('q', "齊騎啟氣槍強橋喬切親輕清情慶窮區驅權全"),
    ('r', "熱認日榮"),
    ('s', "賽殺山閃傷賞燒設神聖師時實史勢視獸書術樹雙誰水說絲死四蘇速歲孫鎖"),
    ('t', "台態彈湯堂逃討騰體天條鐵聽通同銅統頭圖塗團推退脫"),
    ('w', "灣玩萬網衛溫文聞問無五舞霧物務"),
    ('x', "西習戲俠峽線鄉翔詳響項象蕭曉小校笑協寫謝新星興行幸兄胸雄休修虛許續宣懸選學雪尋"),
    ('y', "壓亞煙嚴研言顏炎演艷陽養樣妖遙藥業葉醫儀遺藝億異翼陰銀飲隱英櫻鷹應營迎贏影硬擁優遊友誘魚與語獄馭元園圓原源遠願約越躍雲運"),
    ('z', "雜災載暫贊臟葬早造責擇澤增贈戰張漲帳趙照遮這真針陣爭整正證職執紙志製智質治鐘終種眾週洲豬諸逐燭主著助鑄築住駐專轉裝壯追準桌資紫總縱組鑽醉尊"),
];

/// Look up the lowercase ASCII Pinyin initial (`'a'..='z'`) for a Hanzi character.
pub fn hanzi_pinyin_initial(ch: char) -> Option<char> {
    if !('\u{4E00}'..='\u{9FFF}').contains(&ch) {
        return None;
    }
    for &(init, chars) in PINYIN_GROUPS {
        if chars.contains(ch) {
            return Some(init);
        }
    }
    for &(init, chars) in EXTRA_PINYIN_GROUPS {
        if chars.contains(ch) {
            return Some(init);
        }
    }
    None
}

/// Extract searchable initials from a title or filename:
/// - Each CJK character maps to its Pinyin initial (`"最终幻想"` -> `"zhhx"`).
/// - Each ASCII word contributes its leading letter (`"Final Fantasy"` -> `"ff"`).
/// - ASCII digits are preserved verbatim (`"拳皇97"` -> `"qh97"`, `"FF7"` -> `"f7"` / `"ff7"`).
pub fn text_initials(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(64));
    let mut in_ascii_word = false;
    for ch in input.chars() {
        if ch.is_ascii_alphabetic() {
            if !in_ascii_word {
                out.push(ch.to_ascii_lowercase());
                in_ascii_word = true;
            }
        } else if ch.is_ascii_digit() {
            out.push(ch);
            in_ascii_word = false;
        } else {
            in_ascii_word = false;
            if let Some(init) = hanzi_pinyin_initial(ch) {
                out.push(init);
            }
        }
    }
    out
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut h_chars = haystack.chars();
    for nc in needle.chars() {
        if !h_chars.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}

/// Compute relevance score for a game against a user query.
/// Supports space-separated multi-token AND matching across:
/// - Game title (direct substring + Pinyin/ASCII initials + fuzzy initials subsequence)
/// - ROM filename (direct substring + initials)
/// - Platform ID & name (e.g. `"gba bkm"`)
pub fn match_score(
    query: &str,
    title: &str,
    filename: &str,
    platform_id: &str,
    platform_name: &str,
) -> Option<u32> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(0);
    }

    let title_lower = title.to_ascii_lowercase();
    let file_lower = filename.to_ascii_lowercase();
    let plat_id_lower = platform_id.to_ascii_lowercase();
    let plat_name_lower = platform_name.to_ascii_lowercase();

    let mut title_init_cache: Option<String> = None;
    let mut file_init_cache: Option<String> = None;

    let mut total_score: u32 = 0;

    for raw_tok in trimmed.split_whitespace() {
        let tok = raw_tok.to_ascii_lowercase();
        let mut best: Option<u32> = None;

        if title_lower.starts_with(&tok) {
            best = Some(140);
        } else if title_lower.contains(&tok) {
            best = Some(100);
        } else if file_lower.starts_with(&tok) {
            best = Some(95);
        } else if file_lower.contains(&tok) {
            best = Some(85);
        }

        if best.is_none() || best < Some(115) {
            let t_init = title_init_cache.get_or_insert_with(|| text_initials(title));
            if t_init.starts_with(&tok) {
                best = best.max(Some(115));
            } else if t_init.contains(&tok) {
                best = best.max(Some(88));
            } else if tok.len() >= 2 && tok.is_ascii() && is_subsequence(&tok, t_init) {
                best = best.max(Some(45));
            }
        }

        if best.is_none() {
            let f_init = file_init_cache.get_or_insert_with(|| text_initials(filename));
            if f_init.starts_with(&tok) {
                best = Some(82);
            } else if f_init.contains(&tok) {
                best = Some(72);
            }
        }

        if best.is_none()
            && (plat_id_lower == tok
                || plat_id_lower.contains(&tok)
                || plat_name_lower.contains(&tok))
        {
            best = Some(60);
        }

        total_score += best?;
    }

    Some(total_score)
}

/// Convenience boolean predicate for search filtering.
pub fn matches_query(
    query: &str,
    title: &str,
    filename: &str,
    platform_id: &str,
    platform_name: &str,
) -> bool {
    match_score(query, title, filename, platform_id, platform_name).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_chinese_pinyin_and_ascii_initials() {
        assert_eq!(text_initials("最终幻想 VII"), "zhhxv");
        assert_eq!(text_initials("恶魔城：晓月圆舞曲"), "emcxyywq");
        assert_eq!(text_initials("精灵宝可梦 绿宝石"), "jlbkmlbs");
        assert_eq!(text_initials("合金弹头 3"), "hjdt3");
        assert_eq!(text_initials("拳皇97"), "qh97");
        assert_eq!(text_initials("黄金太阳：开启的封印"), "hjtykqdfy");
        assert_eq!(text_initials("Metroid Zero Mission"), "mzm");
    }

    #[test]
    fn matches_pinyin_acronyms_keywords_and_platform_tokens() {
        assert!(matches_query(
            "emc",
            "恶魔城：晓月圆舞曲",
            "Castlevania.gba",
            "gba",
            "Game Boy Advance"
        ));
        assert!(matches_query(
            "bkm",
            "精灵宝可梦 绿宝石",
            "Pokemon Emerald.gba",
            "gba",
            "Game Boy Advance"
        ));
        assert!(matches_query(
            "gba bkm",
            "精灵宝可梦 绿宝石",
            "Pokemon Emerald.gba",
            "gba",
            "Game Boy Advance"
        ));
        assert!(!matches_query(
            "ps1 bkm",
            "精灵宝可梦 绿宝石",
            "Pokemon Emerald.gba",
            "gba",
            "Game Boy Advance"
        ));
        assert!(matches_query(
            "mzm",
            "银河战士：零点任务",
            "Metroid Zero Mission.gba",
            "gba",
            "Game Boy Advance"
        ));
        assert!(matches_query(
            "qh97",
            "拳皇97",
            "kof97.zip",
            "neogeo",
            "Neo Geo"
        ));
    }

    #[test]
    fn ranks_prefix_matches_above_substring_matches() {
        let s1 = match_score("emc", "恶魔城：晓月圆舞曲", "aria.gba", "gba", "GBA").unwrap();
        let s2 = match_score("xy", "恶魔城：晓月圆舞曲", "aria.gba", "gba", "GBA").unwrap();
        assert!(s1 > s2);
    }
}
