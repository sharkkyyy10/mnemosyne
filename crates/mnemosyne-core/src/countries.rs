//! Embedded ISO 3166-1 country table: English and French names, common aliases and
//! demonyms. Each line is `CODE: alias, alias, ...`. Accents are folded when the table is
//! loaded, so `etats-unis` and `états-unis` both match.

pub const TABLE: &str = r"
AD: andorra, andorre, andorran
AE: united arab emirates, emirats arabes unis, emirati, emirates
AF: afghanistan, afghan, afghane
AG: antigua and barbuda, antigua-et-barbuda
AI: anguilla
AL: albania, albanie, albanian, albanais, albanaise
AM: armenia, arménie, armenian, arménien, arménienne
AO: angola, angolan, angolais
AQ: antarctica, antarctique
AR: argentina, argentine, argentinian, argentin
AS: american samoa, samoa américaines
AT: austria, autriche, austrian, autrichien, autrichienne, österreich
AU: australia, australie, australian, australien, australienne
AW: aruba
AX: aland islands, åland, îles åland
AZ: azerbaijan, azerbaïdjan, azerbaijani
BA: bosnia and herzegovina, bosnie-herzégovine, bosnia, bosnie, bosnian
BB: barbados, barbade
BD: bangladesh, bangladeshi
BE: belgium, belgique, belgian, belge, belges, belgië
BF: burkina faso, burkinabe
BG: bulgaria, bulgarie, bulgarian, bulgare
BH: bahrain, bahreïn
BI: burundi
BJ: benin, bénin, beninese, béninois
BL: saint barthelemy, saint-barthélemy
BM: bermuda, bermudes
BN: brunei, brunéi
BO: bolivia, bolivie, bolivian, bolivien
BQ: caribbean netherlands, pays-bas caribéens, bonaire
BR: brazil, brésil, brazilian, brésilien, brésilienne, brasil
BS: bahamas
BT: bhutan, bhoutan
BV: bouvet island, île bouvet
BW: botswana
BY: belarus, biélorussie, belarusian
BZ: belize
CA: canada, canadian, canadien, canadienne, canadiens
CC: cocos islands, îles cocos
CD: democratic republic of the congo, république démocratique du congo, dr congo, drc, rdc
CF: central african republic, république centrafricaine, centrafrique
CG: republic of the congo, république du congo, congo
CH: switzerland, suisse, swiss, suisses, schweiz, svizzera
CI: ivory coast, côte d'ivoire, cote d'ivoire, ivorian, ivoirien, ivoirienne
CK: cook islands, îles cook
CL: chile, chili, chilean, chilien, chilienne
CM: cameroon, cameroun, cameroonian, camerounais, camerounaise
CN: china, chine, chinese, chinois, chinoise
CO: colombia, colombie, colombian, colombien, colombienne
CR: costa rica, costa rican, costaricien
CU: cuba, cuban, cubain, cubaine
CV: cape verde, cap-vert, cabo verde
CW: curacao, curaçao
CX: christmas island, île christmas
CY: cyprus, chypre, cypriot, chypriote
CZ: czechia, czech republic, tchéquie, république tchèque, czech, tchèque
DE: germany, allemagne, german, allemand, allemande, allemands, deutschland, alemania
DJ: djibouti
DK: denmark, danemark, danish, danois, danoise, dane
DM: dominica
DO: dominican republic, république dominicaine, dominican
DZ: algeria, algérie, algerian, algérien, algérienne
EC: ecuador, équateur, ecuadorian, équatorien
EE: estonia, estonie, estonian, estonien, estonienne
EG: egypt, égypte, egyptian, égyptien, égyptienne
EH: western sahara, sahara occidental
ER: eritrea, érythrée, eritrean
ES: spain, espagne, spanish, espagnol, espagnole, espagnols, españa, espana, spaniard
ET: ethiopia, éthiopie, ethiopian, éthiopien
FI: finland, finlande, finnish, finlandais, finlandaise, suomi
FJ: fiji, fidji
FK: falkland islands, îles malouines, falklands
FM: micronesia, micronésie
FO: faroe islands, îles féroé
FR: france, french, français, française, francais, francaise, françaises, francia, frankreich
GA: gabon, gabonese, gabonais
GB: united kingdom, royaume-uni, great britain, grande-bretagne, britain, british, britannique, england, angleterre, scotland, écosse, wales, pays de galles
GD: grenada
GE: georgia, géorgie, georgian, géorgien
GF: french guiana, guyane, guyane française
GG: guernsey, guernesey
GH: ghana, ghanaian, ghanéen
GI: gibraltar
GL: greenland, groenland
GM: gambia, gambie
GN: guinea, guinée, guinean, guinéen
GP: guadeloupe
GQ: equatorial guinea, guinée équatoriale
GR: greece, grèce, greek, grec, grecque, grecs
GS: south georgia, géorgie du sud
GT: guatemala, guatemalan
GU: guam
GW: guinea-bissau, guinée-bissau
GY: guyana
HK: hong kong, hong-kong
HM: heard island and mcdonald islands, îles heard-et-macdonald
HN: honduras, honduran
HR: croatia, croatie, croatian, croate, hrvatska
HT: haiti, haïti, haitian, haïtien
HU: hungary, hongrie, hungarian, hongrois, hongroise
ID: indonesia, indonésie, indonesian, indonésien, indonésienne
IE: ireland, irlande, irish, irlandais, irlandaise
IL: israel, israël, israeli, israélien, israélienne
IM: isle of man, île de man
IN: india, inde, indian, indien, indienne, bharat
IO: british indian ocean territory, territoire britannique de l'océan indien
IQ: iraq, irak, iraqi, irakien
IR: iran, iranian, iranien, iranienne
IS: iceland, islande, icelandic, islandais
IT: italy, italie, italian, italien, italienne, italiens, italia
JE: bailiwick of jersey
JM: jamaica, jamaïque, jamaican, jamaïcain
JO: jordan, jordanie, jordanian, jordanien
JP: japan, japon, japanese, japonais, japonaise, nippon
KE: kenya, kenyan, kényan
KG: kyrgyzstan, kirghizistan, kyrgyz
KH: cambodia, cambodge, cambodian, cambodgien
KI: kiribati
KM: comoros, comores
KN: saint kitts and nevis, saint-christophe-et-niévès
KP: north korea, corée du nord, north korean
KR: south korea, corée du sud, korea, corée, korean, coréen, coréenne
KW: kuwait, koweït, kuwaiti
KY: cayman islands, îles caïmans
KZ: kazakhstan, kazakh
LA: laos, lao, laotian
LB: lebanon, liban, lebanese, libanais, libanaise
LC: saint lucia, sainte-lucie
LI: liechtenstein
LK: sri lanka, sri lankan
LR: liberia, libéria, liberian
LS: lesotho
LT: lithuania, lituanie, lithuanian, lituanien
LU: luxembourg, luxembourgish, luxembourgeois, luxembourgeoise
LV: latvia, lettonie, latvian, letton, lettone
LY: libya, libye, libyan, libyen
MA: morocco, maroc, moroccan, marocain, marocaine, marocains
MC: monaco, monegasque, monégasque
MD: moldova, moldavie, moldovan
ME: montenegro, monténégro
MF: saint martin, saint-martin
MG: madagascar, malagasy, malgache
MH: marshall islands, îles marshall
MK: north macedonia, macédoine du nord, macedonia, macédoine
ML: mali, malian, malien, malienne
MM: myanmar, burma, birmanie, burmese
MN: mongolia, mongolie, mongolian
MO: macao, macau
MP: northern mariana islands, îles mariannes du nord
MQ: martinique
MR: mauritania, mauritanie, mauritanian
MS: montserrat
MT: malta, malte, maltese, maltais
MU: mauritius, île maurice, mauritian, mauricien
MV: maldives, maldivian
MW: malawi
MX: mexico, mexique, mexican, mexicain, mexicaine, méxico
MY: malaysia, malaisie, malaysian, malaisien
MZ: mozambique
NA: namibia, namibie, namibian
NC: new caledonia, nouvelle-calédonie
NE: niger
NF: norfolk island, île norfolk
NG: nigeria, nigéria, nigerian, nigérian
NI: nicaragua, nicaraguan
NL: netherlands, pays-bas, holland, hollande, dutch, néerlandais, néerlandaise, nederland
NO: norway, norvège, norwegian, norvégien, norvégienne, norge
NP: nepal, népal, nepalese, népalais
NR: nauru
NU: niue
NZ: new zealand, nouvelle-zélande, new zealander, néo-zélandais
OM: oman, omani
PA: panama, panamanian
PE: peru, pérou, peruvian, péruvien
PF: french polynesia, polynésie française
PG: papua new guinea, papouasie-nouvelle-guinée
PH: philippines, filipino, philippin, philippine
PK: pakistan, pakistani, pakistanais
PL: poland, pologne, polish, polonais, polonaise, polska
PM: saint pierre and miquelon, saint-pierre-et-miquelon
PN: pitcairn islands, îles pitcairn
PR: puerto rico, porto rico, puerto rican
PS: palestine, palestinian, palestinien
PT: portugal, portuguese, portugais, portugaise
PW: palau, palaos
PY: paraguay, paraguayan
QA: qatar, qatari
RE: la réunion
RO: romania, roumanie, romanian, roumain, roumaine
RS: serbia, serbie, serbian, serbe
RU: russia, russie, russian, russe, russes, russian federation, fédération de russie
RW: rwanda, rwandan, rwandais
SA: saudi arabia, arabie saoudite, saudi, saoudien
SB: solomon islands, îles salomon
SC: seychelles
SD: sudan, soudan, sudanese, soudanais
SE: sweden, suède, swedish, suédois, suédoise, sverige
SG: singapore, singapour, singaporean, singapourien
SH: saint helena, sainte-hélène
SI: slovenia, slovénie, slovenian, slovène
SJ: svalbard and jan mayen, svalbard et jan mayen
SK: slovakia, slovaquie, slovak, slovaque
SL: sierra leone
SM: san marino, saint-marin
SN: senegal, sénégal, senegalese, sénégalais, sénégalaise
SO: somalia, somalie, somali
SR: suriname
SS: south sudan, soudan du sud
ST: sao tome and principe, são tomé-et-príncipe
SV: el salvador, salvadoran
SX: sint maarten
SY: syria, syrie, syrian, syrien
SZ: eswatini, swaziland
TC: turks and caicos islands, îles turques-et-caïques
TD: chad, tchad, chadian, tchadien
TF: french southern territories, terres australes françaises
TG: togo, togolese, togolais
TH: thailand, thaïlande, thai, thaïlandais
TJ: tajikistan, tadjikistan
TK: tokelau
TL: timor-leste, east timor, timor oriental
TM: turkmenistan, turkménistan
TN: tunisia, tunisie, tunisian, tunisien, tunisienne
TO: tonga
TR: turkey, türkiye, turquie, turkish, turc, turque
TT: trinidad and tobago, trinité-et-tobago
TV: tuvalu
TW: taiwan, taïwan, taiwanese, taïwanais
TZ: tanzania, tanzanie, tanzanian
UA: ukraine, ukrainian, ukrainien, ukrainienne
UG: uganda, ouganda, ugandan
UM: united states minor outlying islands, îles mineures éloignées des états-unis
US: united states, united states of america, états-unis, etats-unis, american, américain, américaine, américains, estados unidos
UY: uruguay, uruguayan
UZ: uzbekistan, ouzbékistan, uzbek
VA: vatican, vatican city, holy see, saint-siège
VC: saint vincent and the grenadines, saint-vincent-et-les-grenadines
VE: venezuela, venezuelan, vénézuélien
VG: british virgin islands, îles vierges britanniques
VI: us virgin islands, îles vierges des états-unis
VN: vietnam, viet nam, viêt nam, vietnamese, vietnamien
VU: vanuatu
WF: wallis and futuna, wallis-et-futuna
WS: samoa
XK: kosovo
YE: yemen, yémen, yemeni
YT: mayotte
ZA: south africa, afrique du sud, south african, sud-africain
ZM: zambia, zambie, zambian
ZW: zimbabwe, zimbabwean
";

/// Case-sensitive abbreviations, matched against the original-case text only.
pub const ABBREVIATIONS: &[(&str, &str)] = &[
    ("USA", "US"),
    ("U.S.A.", "US"),
    ("U.S.", "US"),
    ("US", "US"),
    ("UK", "GB"),
    ("U.K.", "GB"),
    ("UAE", "AE"),
    ("DRC", "CD"),
];
