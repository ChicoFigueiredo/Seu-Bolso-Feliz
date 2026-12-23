//! O motor de vigias (spec 19 §3, ADR-024): puro, sem banco, relógio ou rede.
//!
//! Cada compromisso tem vigias, e são eles que procuram a prova: o movimento do banco que
//! concilia a ocorrência, ou o documento que se liga a ela. [`avaliar`] recebe o que já se
//! sabe e devolve as ligações a fazer e as perguntas que só o usuário responde. Aplicar as
//! ligações e avaliar de novo não devolve mais nada.
//!
//! As regras (spec 19 §3.2):
//!
//! 1. **Janela**: do dia seguinte ao vencimento da ocorrência anterior até ela ser
//!    conciliada, nunca antes do início do acompanhamento.
//! 2. **Identidade antes de valor**: conta (quando há) e [`Quem`].
//! 3. **Sinal**: saída só casa débito; entrada, só crédito.
//! 4. **Candidato único dentro da faixa** com vigia ativo: age.
//! 5. **Mais de uma ocorrência aberta**: a mais antiga, salvo competência dita pelo documento.
//! 6. **Vários débitos** somam na ordem de data até a faixa; a sobra vai para a próxima.
//! 7. **Dois indistinguíveis**, ou um movimento que dois compromissos reivindicam: empate.
//! 8. **Fora da faixa** pergunta; banco e pago informado que discordam, também.
//! 9. **Rascunho** nunca age: uma pergunta só, com o pré-teste.
//! 10. **O que foi desfeito não volta.**
//! 11. **Sem dono**: documento financeiro que nenhum vigia reivindicou.
//! 12. **Comprovante sem o débito**: vincula e informa o pagamento.
//! 13. **Comprovante de um débito já conhecido** (mesmo valor, até um dia de diferença, um só
//!     movimento assim) não é Sem dono: é a prova dele, e vai para a ocorrência do movimento.
//! 14. **IOF de compra internacional**: a linha do IOF e a da compra são um pagamento só.
//!
//! Nenhum CPF, CNPJ, valor ou nome vai a log: o `Debug` de [`Quem`] esconde o documento.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::conciliacao::{Config, entra, normalizar};
use crate::{
    Centavos, Competencia, Conciliacao, Data, EstadoDaOcorrencia, IdOcorrencia, MovimentoDoExtrato,
    Natureza, NovoRecorrente, Ocorrencia,
};

/// Quantos dígitos visíveis um documento mascarado precisa ter para identificar alguém.
const DIGITOS_VISIVEIS_MINIMOS: usize = 4;
/// Quantos dias depois da conciliação um documento ainda pode ser o dela.
const FOLGA_DO_DOCUMENTO: i64 = 5;
/// Uma fonte sem dado há mais do que isto está cega.
const DIAS_ATE_CEGAR: i64 = 2;

// ---------------------------------------------------------------------------------------
// Tipos
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EstadoDoVigia {
    Rascunho,
    Ativo,
}

/// Valores em módulo, inclusive nas pontas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Faixa {
    pub de: Centavos,
    pub ate: Centavos,
}

impl Faixa {
    pub fn contem(&self, valor: Centavos) -> bool {
        self.de <= valor && valor <= self.ate
    }
}

/// A identidade procurada. Basta um dos campos preenchidos casar; `doc` é só dígitos.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quem {
    pub texto: Option<String>,
    pub nome: Option<String>,
    pub doc: Option<String>,
}

impl fmt::Debug for Quem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Quem")
            .field("texto", &self.texto)
            .field("nome", &self.nome)
            .field("doc", &self.doc.as_ref().map(|_| "<oculto>"))
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Procura {
    /// `conta` é a conta do extrato.
    Banco { conta: Option<String>, quem: Quem },
    Documento {
        #[serde(rename = "tipo_de_documento")]
        tipo: Option<String>,
        quem: Quem,
    },
}

impl Procura {
    pub fn quem(&self) -> &Quem {
        match self {
            Procura::Banco { quem, .. } | Procura::Documento { quem, .. } => quem,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vigia {
    pub id: String,
    pub estado: EstadoDoVigia,
    pub procura: Procura,
    pub faixa: Option<Faixa>,
}

impl Vigia {
    /// Por que o vigia não vale (sem `Quem` preenchido, ou faixa ao contrário).
    pub fn motivo_de_invalidez(&self) -> Option<&'static str> {
        let quem = self.procura.quem();
        let palavra = |t: &Option<String>| t.as_deref().is_some_and(|t| !palavras(t).is_empty());
        let doc = quem.doc.as_deref();
        if doc.is_some_and(|d| d.is_empty() || !d.chars().all(|c| c.is_ascii_digit())) {
            return Some("o documento do vigia tem só dígitos");
        }
        if !palavra(&quem.texto) && !palavra(&quem.nome) && doc.is_none() {
            return Some("o vigia precisa dizer quem procura (texto, nome ou documento)");
        }
        if self.faixa.is_some_and(|f| f.de.0 < 0 || f.de > f.ate) {
            return Some("a faixa do vigia está ao contrário");
        }
        None
    }
}

/// Vigentes para uma competência: a lista de maior `desde` <= competência.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VigiasDoCompromisso {
    pub recorrente: String,
    pub desde: Competencia,
    pub vigias: Vec<Vigia>,
}

/// Os vigias do compromisso que valem na competência.
pub fn vigentes<'a>(
    todos: &'a [VigiasDoCompromisso],
    recorrente: &str,
    competencia: Competencia,
) -> &'a [Vigia] {
    todos
        .iter()
        .filter(|v| v.recorrente == recorrente && v.desde <= competencia)
        .max_by_key(|v| v.desde)
        .map_or(&[], |v| v.vigias.as_slice())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentoAchado {
    pub sha256: String,
    pub nome: String,
    /// O tipo que o padrão reconheceu (`boleto`, `comprovante`…); vazio sem padrão.
    pub tipo: String,
    pub favorecido: Option<String>,
    pub doc: Option<String>,
    pub valor: Option<Centavos>,
    pub data: Option<Data>,
    pub vencimento: Option<Data>,
    pub competencia: Option<Competencia>,
    pub comprova_pagamento: bool,
    pub canal_filtrado: bool,
    /// A data de origem do arquivo (a da origem mais antiga), e não a da entrada na Caixa.
    #[serde(default)]
    pub chegou: Option<Data>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum LuzDaProva {
    SemVigia,
    Achou,
    Procurando,
    /// `dias` sem coleta; `None` quando nunca houve.
    Cega {
        dias: Option<u32>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Luzes {
    pub banco: LuzDaProva,
    pub documento: LuzDaProva,
}

/// Até quando uma fonte trouxe dado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColetaDaFonte {
    /// O id do estado das fontes (`pluggy`, `pluggy:<conta>`, `gmail:<id>`…).
    pub fonte: String,
    pub conta_do_extrato: Option<String>,
    /// Segundos Unix UTC do dado mais novo; `None` quando nunca houve.
    pub dado_ate: Option<i64>,
    pub erro: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Acao {
    Conciliar {
        ocorrencia: IdOcorrencia,
        movimento: String,
        valor: Centavos,
        data: Data,
        vigia: String,
    },
    Vincular {
        ocorrencia: IdOcorrencia,
        sha256: String,
        vigia: String,
        informar: Option<(Centavos, Data)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motivo {
    Empate,
    ForaDaFaixa,
    Divergencia,
    SemDono,
    Rascunho,
}

impl Motivo {
    fn texto(self) -> &'static str {
        match self {
            Motivo::Empate => "empate",
            Motivo::ForaDaFaixa => "fora_da_faixa",
            Motivo::Divergencia => "divergencia",
            Motivo::SemDono => "sem_dono",
            Motivo::Rascunho => "rascunho",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Achado {
    Movimento(MovimentoDoExtrato),
    Documento(DocumentoAchado),
}

impl Achado {
    /// O que identifica o achado: o movimento ou o sha256.
    pub fn chave(&self) -> &str {
        match self {
            Achado::Movimento(m) => &m.movimento,
            Achado::Documento(d) => &d.sha256,
        }
    }
}

/// `id` é estável: o mesmo caso gera o mesmo id em toda rodada, no PC e no Hub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pergunta {
    pub id: String,
    pub motivo: Motivo,
    pub ocorrencia: Option<IdOcorrencia>,
    pub vigia: Option<String>,
    pub achados: Vec<Achado>,
    pub pre_teste: Option<PreTeste>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rodada {
    pub acoes: Vec<Acao>,
    pub perguntas: Vec<Pergunta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreTeste {
    pub meses: u32,
    pub achados: u32,
    pub empates: u32,
    pub faltaram: Vec<Competencia>,
}

impl PreTeste {
    /// Achou o pagamento certo em todos os meses, sem empate.
    pub fn certeiro(&self) -> bool {
        self.meses > 0 && self.achados == self.meses && self.empates == 0
    }
}

/// Um pagamento já provado pelo banco: a matéria do pré-teste e dos rascunhos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Paga {
    pub ocorrencia: IdOcorrencia,
    pub vencimento: Data,
    pub movimento: String,
    pub valor: Centavos,
    pub data: Data,
}

/// Um documento já ligado (e não desvinculado).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vinculo {
    pub recorrente: String,
    /// `None`: ligado à regra inteira (um contrato).
    pub ocorrencia: Option<IdOcorrencia>,
    pub sha256: String,
    /// Prova de pagamento (comprovante, contracheque), e não cobrança.
    pub comprova: bool,
}

/// O par que o usuário desfez ou recusou (regra 10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Recusa {
    pub recorrente: String,
    /// `None`: vale para todas as ocorrências do compromisso.
    pub ocorrencia: Option<IdOcorrencia>,
    /// O movimento ou o sha256.
    pub achado: String,
}

/// Tudo o que uma rodada olha.
#[derive(Debug, Clone)]
pub struct EntradaDaRodada {
    pub hoje: Data,
    /// Nada vencido antes disto recebe prova.
    pub inicio: Option<Data>,
    /// As ocorrências dos compromissos vigiados, inclusive as já pagas (a anterior diz onde
    /// a janela começa) e a próxima que ainda vai vencer.
    pub ocorrencias: Vec<Ocorrencia>,
    pub vigias: Vec<VigiasDoCompromisso>,
    pub movimentos: Vec<MovimentoDoExtrato>,
    pub documentos: Vec<DocumentoAchado>,
    /// As conciliações vivas. Só as confirmadas contam: uma sugestão não bloqueia.
    pub conciliacoes: Vec<Conciliacao>,
    pub vinculados: Vec<Vinculo>,
    pub recusas: Vec<Recusa>,
    /// Os ids de pergunta já respondidos sem ligação ("não é meu", "descartar"…).
    pub respondidas: HashSet<String>,
    pub historico: Vec<Paga>,
    /// O primeiro e o último dia do ciclo de hoje.
    pub ciclo: (Data, Data),
}

impl EntradaDaRodada {
    /// Uma entrada vazia para o dia, com o ciclo do corte padrão.
    pub fn vazia(hoje: Data) -> EntradaDaRodada {
        let ciclo = crate::Ciclo::da_data(hoje, crate::DiaDeCorte::PADRAO);
        EntradaDaRodada {
            hoje,
            inicio: None,
            ocorrencias: Vec::new(),
            vigias: Vec::new(),
            movimentos: Vec::new(),
            documentos: Vec::new(),
            conciliacoes: Vec::new(),
            vinculados: Vec::new(),
            recusas: Vec::new(),
            respondidas: HashSet::new(),
            historico: Vec::new(),
            ciclo: (ciclo.inicio, ciclo.fim),
        }
    }
}

/// O que o usuário responde a uma [`Pergunta`] (spec 19 §5). "Ajustar antes" e "abrir a
/// prova" são só da tela (quem ajusta grava `Alteracao::DefinirVigias`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "tipo", rename_all = "snake_case")]
pub enum Resposta {
    /// Empate: é este candidato. `achado` é o movimento ou o sha256.
    Escolher { achado: String },
    /// Empate: nenhum deles.
    Nenhum,
    /// Fora da faixa: "sim, só neste mês".
    SoNesteMes { achado: String },
    /// Fora da faixa: "sim, e alargue a faixa".
    AlargarFaixa { achado: String },
    /// Fora da faixa: "não é".
    NaoE,
    /// Divergência: desfaz o pago informado.
    ValeOBanco,
    /// Divergência: desfaz a conciliação.
    ValeOInformado,
    /// Sem dono: compromisso novo (uma vez só ou que se repete, pela frequência), com o
    /// documento ligado; `vigiar` já monta o vigia de documento.
    CompromissoNovo {
        recorrente: Box<NovoRecorrente>,
        vigiar: bool,
    },
    /// Sem dono: ligar a um compromisso que já existe.
    LigarA { ocorrencia: IdOcorrencia },
    /// Sem dono: "não é meu".
    NaoEMeu,
    /// Rascunho: ativar.
    Ativar,
    /// Rascunho: descartar.
    Descartar,
}

/// Uma ligação que os vigias fizeram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeitoPeloVigia {
    /// Os ids no histórico, a principal primeiro (é a que se desfaz).
    pub alteracoes: Vec<String>,
    pub ocorrencia: IdOcorrencia,
    /// O nome do compromisso.
    pub nome: String,
    pub valor: Option<Centavos>,
    pub vigia: String,
}

/// O que uma rodada fez.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumoDaRodada {
    pub conciliados: Vec<FeitoPeloVigia>,
    pub vinculados: Vec<FeitoPeloVigia>,
    /// O que não deu para gravar (sem valor nem nome).
    pub falhas: Vec<String>,
    /// Quantas perguntas a rodada deixou.
    pub perguntas: u32,
}

// ---------------------------------------------------------------------------------------
// Identidade
// ---------------------------------------------------------------------------------------

/// As palavras do texto, sem acento nem caixa.
fn palavras(texto: &str) -> Vec<String> {
    normalizar(texto)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `procurado` aparece em `texto` como sequência de palavras inteiras.
fn contem_palavras(texto: &str, procurado: &str) -> bool {
    let (t, p) = (palavras(texto), palavras(procurado));
    !p.is_empty() && t.windows(p.len()).any(|j| j == p.as_slice())
}

/// Os dígitos de um documento, com `None` onde está mascarado.
pub(crate) fn padrao_do_documento(texto: &str) -> Vec<Option<char>> {
    texto
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(Some(c)),
            '*' | 'x' | 'X' | '•' | '·' | '#' => Some(None),
            _ => None,
        })
        .collect()
}

/// O documento (talvez mascarado) é o procurado: mesmo tamanho e os dígitos visíveis iguais.
fn mesmo_documento(achado: &str, procurado: &str) -> bool {
    let padrao = padrao_do_documento(achado);
    let visiveis = padrao.iter().flatten().count();
    let inteiro = visiveis == padrao.len();
    padrao.len() == procurado.len()
        && (inteiro || visiveis >= DIGITOS_VISIVEIS_MINIMOS)
        && padrao
            .iter()
            .zip(procurado.chars())
            .all(|(a, p)| a.is_none_or(|a| a == p))
}

/// O movimento é de quem o vigia procura, na conta dele (regra 2).
fn identidade_do_movimento(vigia: &Vigia, m: &MovimentoDoExtrato) -> bool {
    let Procura::Banco { conta, quem } = &vigia.procura else {
        return false;
    };
    if conta
        .as_deref()
        .is_some_and(|c| normalizar(c).trim() != normalizar(&m.conta_do_extrato).trim())
    {
        return false;
    }
    let contraparte = m.contraparte.as_deref().unwrap_or_default();
    quem.texto
        .as_deref()
        .is_some_and(|t| contem_palavras(&m.descricao, t))
        || quem
            .nome
            .as_deref()
            .is_some_and(|n| contem_palavras(contraparte, n) || contem_palavras(&m.descricao, n))
        || quem.doc.as_deref().is_some_and(|d| {
            [&m.contraparte_doc, &m.cnpj_do_comerciante]
                .into_iter()
                .flatten()
                .any(|a| mesmo_documento(a, d))
        })
}

fn identidade_do_documento(vigia: &Vigia, d: &DocumentoAchado) -> bool {
    let Procura::Documento { tipo, quem } = &vigia.procura else {
        return false;
    };
    if tipo
        .as_deref()
        .is_some_and(|t| normalizar(t) != normalizar(&d.tipo))
    {
        return false;
    }
    let favorecido = d.favorecido.as_deref().unwrap_or_default();
    quem.texto
        .as_deref()
        .is_some_and(|t| contem_palavras(favorecido, t) || contem_palavras(&d.nome, t))
        || quem
            .nome
            .as_deref()
            .is_some_and(|n| contem_palavras(favorecido, n))
        || quem
            .doc
            .as_deref()
            .is_some_and(|x| d.doc.as_deref().is_some_and(|a| mesmo_documento(a, x)))
}

/// Tipos do extrato que nunca pagam compromisso (regra 3).
fn tipos_excluidos() -> Vec<String> {
    Config::default().tipos_excluidos
}

// ---------------------------------------------------------------------------------------
// Ids
// ---------------------------------------------------------------------------------------

fn resumo_curto(partes: &[&str]) -> String {
    let mut h = Sha256::new();
    for p in partes {
        h.update(p.as_bytes());
        h.update([0]);
    }
    h.finalize()
        .iter()
        .take(10)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// O id estável da pergunta: motivo, ocorrência (ou compromisso), vigia e achados ordenados.
pub fn id_da_pergunta(motivo: Motivo, sujeito: &str, vigia: &str, achados: &[&str]) -> String {
    let mut ordenados = achados.to_vec();
    ordenados.sort_unstable();
    let mut partes = vec![motivo.texto(), sujeito, vigia];
    partes.extend(ordenados);
    format!("perg-{}", resumo_curto(&partes))
}

fn pergunta(
    motivo: Motivo,
    ocorrencia: Option<IdOcorrencia>,
    vigia: Option<String>,
    achados: Vec<Achado>,
) -> Pergunta {
    let sujeito = ocorrencia.as_ref().map(ToString::to_string);
    let chaves: Vec<&str> = achados.iter().map(Achado::chave).collect();
    Pergunta {
        id: id_da_pergunta(
            motivo,
            sujeito.as_deref().unwrap_or_default(),
            vigia.as_deref().unwrap_or_default(),
            &chaves,
        ),
        motivo,
        ocorrencia,
        vigia,
        achados,
        pre_teste: None,
    }
}

// ---------------------------------------------------------------------------------------
// Janela e candidatos
// ---------------------------------------------------------------------------------------

/// Um mês antes, mais um dia: a janela de quem não tem ocorrência anterior.
fn um_mes_antes(data: Data) -> Data {
    Competencia::de_data(data)
        .somar_meses(-1)
        .dia(data.dia)
        .somar_dias(1)
}

/// Uma ocorrência com o começo da janela dela (regra 1).
struct Vigiada<'a> {
    ocorrencia: &'a Ocorrencia,
    desde: Data,
}

/// Por compromisso, as ocorrências que podem receber prova, da mais antiga à mais nova.
fn vigiadas(e: &EntradaDaRodada) -> BTreeMap<&str, Vec<Vigiada<'_>>> {
    let mut por: BTreeMap<&str, Vec<&Ocorrencia>> = BTreeMap::new();
    for o in &e.ocorrencias {
        por.entry(&o.id.recorrente).or_default().push(o);
    }
    por.into_iter()
        .map(|(rec, mut lista)| {
            lista.sort_by_key(|o| (o.vencimento, o.id.competencia));
            let mut anterior: Option<Data> = None;
            let mut saida = Vec::new();
            for o in lista {
                let desde =
                    anterior.map_or_else(|| um_mes_antes(o.vencimento), |a: Data| a.somar_dias(1));
                anterior = Some(o.vencimento);
                let fora = o.suprimida()
                    || o.estado == EstadoDaOcorrencia::Dispensada
                    || o.natureza == Natureza::DescontoEmFolha
                    || o.cortada(e.inicio);
                if !fora {
                    saida.push(Vigiada {
                        ocorrencia: o,
                        desde: e.inicio.map_or(desde, |i| desde.max(i)),
                    });
                }
            }
            (rec, saida)
        })
        .collect()
}

fn recusado(e: &EntradaDaRodada, o: &IdOcorrencia, achado: &str) -> bool {
    e.recusas.iter().any(|r| {
        r.recorrente == o.recorrente
            && r.ocorrencia.as_ref().is_none_or(|x| x == o)
            && r.achado == achado
    })
}

/// Um achado que serve a uma ocorrência: o índice, o que resta dele e o vigia que o viu.
#[derive(Debug, Clone)]
struct Candidato {
    indice: usize,
    valor: i64,
    vigia: String,
}

/// O que se fez (ou se pergunta) sobre uma ocorrência.
struct Plano {
    ocorrencia: IdOcorrencia,
    /// (achado, quanto dele, vigia).
    usa: Vec<(usize, i64, String)>,
}

struct Duvida {
    ocorrencia: IdOcorrencia,
    motivo: Motivo,
    candidatos: Vec<Candidato>,
}

#[derive(Default)]
struct Proposta {
    planos: Vec<Plano>,
    duvidas: Vec<Duvida>,
    /// Os achados que o compromisso reivindica dentro da faixa.
    reivindica: BTreeSet<usize>,
}

/// Quantas das ocorrências (já vencidas) ainda cabem receber um achado cada.
fn vencidas(abertas: &[&Vigiada<'_>], hoje: Data) -> usize {
    abertas
        .iter()
        .filter(|v| v.ocorrencia.vencimento <= hoje)
        .count()
}

// ---------------------------------------------------------------------------------------
// Banco
// ---------------------------------------------------------------------------------------

/// O confirmado de cada ocorrência e de cada movimento.
struct Usos<'a> {
    por_ocorrencia: HashMap<&'a IdOcorrencia, i64>,
    por_movimento: HashMap<&'a str, i64>,
}

fn usos(e: &EntradaDaRodada) -> Usos<'_> {
    let mut u = Usos {
        por_ocorrencia: HashMap::new(),
        por_movimento: HashMap::new(),
    };
    for c in e.conciliacoes.iter().filter(|c| c.confirmada) {
        *u.por_ocorrencia.entry(&c.ocorrencia).or_default() += c.valor.0.abs();
        *u.por_movimento.entry(c.movimento.as_str()).or_default() += c.valor.0.abs();
    }
    u
}

fn do_banco(vigias: &[Vigia]) -> impl Iterator<Item = &Vigia> {
    vigias
        .iter()
        .filter(|v| matches!(v.procura, Procura::Banco { .. }))
}

fn ativos_do_banco(vigias: &[Vigia]) -> impl Iterator<Item = &Vigia> {
    do_banco(vigias).filter(|v| v.estado == EstadoDoVigia::Ativo)
}

/// A faixa que junta as faixas dos vigias ativos; `None` se algum aceita qualquer valor.
fn faixa_dos(vigias: &[&Vigia]) -> Option<Faixa> {
    let mut saida: Option<Faixa> = None;
    for v in vigias {
        let f = v.faixa?;
        saida = Some(saida.map_or(f, |s| Faixa {
            de: s.de.min(f.de),
            ate: s.ate.max(f.ate),
        }));
    }
    saida
}

/// A ocorrência ainda espera o banco: nada conciliado, ou conciliado abaixo da faixa (a sobra
/// de um pagamento anterior).
fn aberta_no_banco(o: &Ocorrencia, ja: i64, faixa: Option<Faixa>) -> bool {
    ja == 0 || faixa.is_some_and(|f| ja < f.de.0 && o.previsto.is_none_or(|p| ja < p.0.abs()))
}

/// Com este total conciliado, a ocorrência ainda espera o banco, pelos vigias dela?
pub(crate) fn aberta_para_o_banco(o: &Ocorrencia, total: i64, vigias: &[Vigia]) -> bool {
    let ativos: Vec<&Vigia> = ativos_do_banco(vigias).collect();
    aberta_no_banco(o, total, faixa_dos(&ativos))
}

/// Uma ocorrência aberta com o que os vigias dela esperam.
struct AbertaNoBanco<'a> {
    base: &'a Vigiada<'a>,
    vigias: Vec<&'a Vigia>,
    faixa: Option<Faixa>,
    ja: i64,
}

impl AbertaNoBanco<'_> {
    /// O quanto ainda cabe: (mínimo, máximo).
    fn cabe(&self) -> (i64, i64) {
        match self.faixa {
            Some(f) => ((f.de.0 - self.ja).max(1), f.ate.0 - self.ja),
            None => (1, i64::MAX),
        }
    }

    /// O que falta para fechar, para repartir um valor.
    fn alvo(&self) -> i64 {
        let (minimo, maximo) = self.cabe();
        let previsto = self.base.ocorrencia.previsto.map(|p| p.0.abs() - self.ja);
        previsto.unwrap_or(maximo).clamp(minimo, maximo.max(minimo))
    }

    fn candidatos(
        &self,
        e: &EntradaDaRodada,
        sobra: &[i64],
        excluidos: &[String],
    ) -> Vec<Candidato> {
        let o = self.base.ocorrencia;
        let mut lista: Vec<Candidato> =
            e.movimentos
                .iter()
                .enumerate()
                .filter(|(i, m)| {
                    sobra[*i] > 0
                        && (m.valor.0 > 0) == entra(o)
                        && !excluidos.contains(&m.tipo)
                        && self.base.desde <= m.data
                        && m.data <= e.hoje
                        && !recusado(e, &o.id, &m.movimento)
                        && !e.conciliacoes.iter().any(|c| {
                            c.confirmada && c.ocorrencia == o.id && c.movimento == m.movimento
                        })
                })
                .filter_map(|(i, m)| {
                    let vigia = self.vigias.iter().find(|v| identidade_do_movimento(v, m))?;
                    Some(Candidato {
                        indice: i,
                        valor: sobra[i],
                        vigia: vigia.id.clone(),
                    })
                })
                .collect();
        lista.sort_by_key(|c| {
            (
                e.movimentos[c.indice].data,
                &e.movimentos[c.indice].movimento,
            )
        });
        lista
    }
}

/// Soma, na ordem de data, os pagamentos menores que a faixa (regra 6). A sobra do último vai
/// para a próxima ocorrência aberta.
fn somar(
    menores: &[Candidato],
    atual: &AbertaNoBanco<'_>,
    proxima: Option<&AbertaNoBanco<'_>>,
    sobra: &mut [i64],
) -> Option<Vec<Plano>> {
    let (minimo, maximo) = atual.cabe();
    let mut soma = 0;
    let mut usa: Vec<(usize, i64, String)> = Vec::new();
    for c in menores {
        usa.push((c.indice, c.valor, c.vigia.clone()));
        soma += c.valor;
        if soma < minimo {
            continue;
        }
        let mut planos = Vec::new();
        if soma > maximo {
            let proxima = proxima?;
            let ultimo = usa.last_mut()?;
            let antes = soma - c.valor;
            let parte = atual.alvo() - antes;
            let resto = c.valor - parte;
            if parte <= 0 || resto > proxima.cabe().1 {
                return None;
            }
            ultimo.1 = parte;
            planos.push(Plano {
                ocorrencia: proxima.base.ocorrencia.id.clone(),
                usa: vec![(c.indice, resto, c.vigia.clone())],
            });
        }
        for (i, parte, _) in usa.iter().chain(planos.iter().flat_map(|p| p.usa.iter())) {
            sobra[*i] -= parte;
        }
        planos.insert(
            0,
            Plano {
                ocorrencia: atual.base.ocorrencia.id.clone(),
                usa,
            },
        );
        return Some(planos);
    }
    None
}

/// Um pagamento só que quita várias ocorrências atrasadas: o valor cabe na soma das faixas.
fn repartir(
    candidato: &Candidato,
    abertas: &[AbertaNoBanco<'_>],
    desde: usize,
    hoje: Data,
    data: Data,
) -> Option<Vec<Plano>> {
    let (mut minimos, mut maximos) = (0_i64, 0_i64);
    let mut escolhidas: Vec<&AbertaNoBanco<'_>> = Vec::new();
    for a in &abertas[desde..] {
        if a.base.ocorrencia.vencimento > hoje || a.base.desde > data {
            break;
        }
        let (minimo, maximo) = a.cabe();
        if maximo == i64::MAX {
            return None;
        }
        minimos += minimo;
        maximos += maximo;
        escolhidas.push(a);
        if escolhidas.len() >= 2 && minimos <= candidato.valor && candidato.valor <= maximos {
            let mut resto = candidato.valor;
            let mut planos = Vec::new();
            for (n, a) in escolhidas.iter().enumerate() {
                let (minimo, maximo) = a.cabe();
                let depois: i64 = escolhidas[n + 1..].iter().map(|x| x.cabe().0).sum();
                let depois_no_maximo: i64 = escolhidas[n + 1..].iter().map(|x| x.cabe().1).sum();
                let parte = a
                    .alvo()
                    .min(resto - depois)
                    .max(resto - depois_no_maximo)
                    .clamp(minimo, maximo);
                resto -= parte;
                planos.push(Plano {
                    ocorrencia: a.base.ocorrencia.id.clone(),
                    usa: vec![(candidato.indice, parte, candidato.vigia.clone())],
                });
            }
            return (resto == 0).then_some(planos);
        }
    }
    None
}

fn propor_banco(
    e: &EntradaDaRodada,
    usos: &Usos<'_>,
    lista: &[Vigiada<'_>],
    excluidos: &[String],
) -> Proposta {
    let mut proposta = Proposta::default();
    let abertas: Vec<AbertaNoBanco<'_>> = lista
        .iter()
        .filter_map(|v| {
            let o = v.ocorrencia;
            let vigias: Vec<&Vigia> =
                ativos_do_banco(vigentes(&e.vigias, &o.id.recorrente, o.id.competencia)).collect();
            if vigias.is_empty() {
                return None;
            }
            let faixa = faixa_dos(&vigias);
            let ja = usos.por_ocorrencia.get(&o.id).copied().unwrap_or(0);
            aberta_no_banco(o, ja, faixa).then_some(AbertaNoBanco {
                base: v,
                vigias,
                faixa,
                ja,
            })
        })
        .collect();
    let mut sobra: Vec<i64> = e
        .movimentos
        .iter()
        .map(|m| {
            m.valor.0.abs()
                - usos
                    .por_movimento
                    .get(m.movimento.as_str())
                    .copied()
                    .unwrap_or(0)
        })
        .collect();

    // O que o compromisso reivindica, antes de distribuir.
    for a in &abertas {
        let (minimo, maximo) = a.cabe();
        proposta.reivindica.extend(
            a.candidatos(e, &sobra, excluidos)
                .into_iter()
                .filter(|c| minimo <= c.valor && c.valor <= maximo)
                .map(|c| c.indice),
        );
    }

    let mut n = 0;
    while n < abertas.len() {
        let a = &abertas[n];
        let ocorrencia = a.base.ocorrencia.id.clone();
        // Já recebeu a sobra da anterior nesta rodada.
        if proposta.planos.iter().any(|p| p.ocorrencia == ocorrencia) {
            n += 1;
            continue;
        }
        let candidatos = a.candidatos(e, &sobra, excluidos);
        if candidatos.is_empty() {
            n += 1;
            continue;
        }
        let (minimo, maximo) = a.cabe();
        let na_faixa: Vec<Candidato> = candidatos
            .iter()
            .filter(|c| minimo <= c.valor && c.valor <= maximo)
            .cloned()
            .collect();
        if let Some(primeiro) = na_faixa.first() {
            let atrasadas: Vec<&Vigiada<'_>> = abertas[n..].iter().map(|x| x.base).collect();
            // Mais candidatos que ocorrências vencidas: não se escolhe por ordem (regra 7).
            if na_faixa.len() > 1 && vencidas(&atrasadas, e.hoje) < na_faixa.len() {
                proposta.duvidas.push(Duvida {
                    ocorrencia,
                    motivo: Motivo::Empate,
                    candidatos: na_faixa,
                });
                break;
            }
            sobra[primeiro.indice] -= primeiro.valor;
            proposta.planos.push(Plano {
                ocorrencia,
                usa: vec![(primeiro.indice, primeiro.valor, primeiro.vigia.clone())],
            });
            n += 1;
            continue;
        }
        let menores: Vec<Candidato> = candidatos
            .iter()
            .filter(|c| c.valor < minimo)
            .cloned()
            .collect();
        let planos = somar(&menores, a, abertas.get(n + 1), &mut sobra).or_else(|| {
            let maior = candidatos.iter().find(|c| c.valor > maximo)?;
            let planos = repartir(maior, &abertas, n, e.hoje, e.movimentos[maior.indice].data)?;
            sobra[maior.indice] = 0;
            Some(planos)
        });
        match planos {
            Some(planos) => {
                proposta.planos.extend(planos);
                n += 1;
            }
            None => {
                proposta.duvidas.push(Duvida {
                    ocorrencia,
                    motivo: Motivo::ForaDaFaixa,
                    candidatos,
                });
                break;
            }
        }
    }
    proposta
}

// ---------------------------------------------------------------------------------------
// Documentos
// ---------------------------------------------------------------------------------------

/// O dia que situa o documento.
fn dia_do_documento(d: &DocumentoAchado, hoje: Data) -> Data {
    d.data.or(d.vencimento).or(d.chegou).unwrap_or(hoje)
}

/// Sem padrão, só PDF e imagem podem ser comprovante ou cobrança.
fn interessa_sem_padrao(d: &DocumentoAchado) -> bool {
    const EXTENSOES: &[&str] = &["pdf", "jpg", "jpeg", "png", "webp", "heic"];
    !d.tipo.trim().is_empty()
        || d.nome
            .rsplit_once('.')
            .is_some_and(|(_, x)| EXTENSOES.iter().any(|e| x.eq_ignore_ascii_case(e)))
}

fn propor_documentos(e: &EntradaDaRodada, lista: &[Vigiada<'_>], comprova: bool) -> Proposta {
    let mut proposta = Proposta::default();
    let ligados: HashSet<&str> = e.vinculados.iter().map(|v| v.sha256.as_str()).collect();
    let abertas: Vec<(&Vigiada<'_>, Vec<&Vigia>)> = lista
        .iter()
        .filter_map(|v| {
            let o = v.ocorrencia;
            let vigias: Vec<&Vigia> = vigentes(&e.vigias, &o.id.recorrente, o.id.competencia)
                .iter()
                .filter(|x| x.estado == EstadoDoVigia::Ativo)
                .filter(|x| matches!(x.procura, Procura::Documento { .. }))
                .collect();
            let ja_tem = e
                .vinculados
                .iter()
                .any(|x| x.ocorrencia.as_ref() == Some(&o.id) && x.comprova == comprova);
            (!vigias.is_empty() && !ja_tem).then_some((v, vigias))
        })
        .collect();

    let mut tomados: HashSet<usize> = HashSet::new();
    for (n, (v, vigias)) in abertas.iter().enumerate() {
        let o = v.ocorrencia;
        let paga_em = e
            .conciliacoes
            .iter()
            .filter(|c| c.confirmada && c.ocorrencia == o.id)
            .map(|c| c.data)
            .max();
        let mut na_faixa: Vec<Candidato> = Vec::new();
        let mut fora: Vec<Candidato> = Vec::new();
        for (i, d) in e.documentos.iter().enumerate() {
            if d.comprova_pagamento != comprova
                || tomados.contains(&i)
                || ligados.contains(d.sha256.as_str())
                || recusado(e, &o.id, &d.sha256)
                || !interessa_sem_padrao(d)
            {
                continue;
            }
            let dia = dia_do_documento(d, e.hoje);
            let no_tempo = match d.competencia {
                Some(c) => c == o.id.competencia,
                None => {
                    v.desde <= dia
                        && paga_em.is_none_or(|p| {
                            dia <= p.max(o.vencimento).somar_dias(FOLGA_DO_DOCUMENTO)
                        })
                }
            };
            if !no_tempo {
                continue;
            }
            let Some(vigia) = vigias.iter().find(|x| identidade_do_documento(x, d)) else {
                continue;
            };
            let cabe = vigia
                .faixa
                .is_none_or(|f| d.valor.is_some_and(|x| f.contem(Centavos(x.0.abs()))));
            let candidato = Candidato {
                indice: i,
                valor: d.valor.map_or(0, |x| x.0.abs()),
                vigia: vigia.id.clone(),
            };
            if cabe {
                na_faixa.push(candidato);
            } else {
                fora.push(candidato);
            }
        }
        proposta
            .reivindica
            .extend(na_faixa.iter().map(|c| c.indice));
        na_faixa.sort_by_key(|c| {
            let d = &e.documentos[c.indice];
            (dia_do_documento(d, e.hoje), &d.sha256)
        });
        if let Some(primeiro) = na_faixa.first() {
            let restantes: Vec<&Vigiada<'_>> = abertas[n..].iter().map(|x| x.0).collect();
            let com_competencia = na_faixa
                .iter()
                .all(|c| e.documentos[c.indice].competencia.is_some());
            if na_faixa.len() > 1
                && (com_competencia || vencidas(&restantes, e.hoje) < na_faixa.len())
            {
                tomados.extend(na_faixa.iter().map(|c| c.indice));
                proposta.duvidas.push(Duvida {
                    ocorrencia: o.id.clone(),
                    motivo: Motivo::Empate,
                    candidatos: na_faixa,
                });
                continue;
            }
            tomados.insert(primeiro.indice);
            proposta.planos.push(Plano {
                ocorrencia: o.id.clone(),
                usa: vec![(primeiro.indice, primeiro.valor, primeiro.vigia.clone())],
            });
        } else if !fora.is_empty() {
            tomados.extend(fora.iter().map(|c| c.indice));
            proposta.duvidas.push(Duvida {
                ocorrencia: o.id.clone(),
                motivo: Motivo::ForaDaFaixa,
                candidatos: fora,
            });
        }
    }
    proposta
}

// ---------------------------------------------------------------------------------------
// Entre compromissos
// ---------------------------------------------------------------------------------------

/// Tira o que dois compromissos disputam (vira empate) e devolve os planos que sobram.
fn arbitrar(
    propostas: Vec<(&str, Proposta)>,
    achado: impl Fn(usize) -> Achado,
    perguntas: &mut Vec<Pergunta>,
) -> Vec<Plano> {
    let mut donos: HashMap<usize, BTreeSet<&str>> = HashMap::new();
    for (rec, p) in &propostas {
        for i in p
            .reivindica
            .iter()
            .copied()
            .chain(p.planos.iter().flat_map(|x| x.usa.iter().map(|u| u.0)))
        {
            donos.entry(i).or_default().insert(rec);
        }
    }
    let disputado = |i: usize| donos.get(&i).is_some_and(|d| d.len() > 1);
    let alheio = |i: usize, rec: &str| donos.get(&i).is_some_and(|d| d.iter().any(|x| *x != rec));

    let mut saida = Vec::new();
    for (rec, proposta) in propostas {
        let mut empatadas: HashSet<IdOcorrencia> = HashSet::new();
        for plano in proposta.planos {
            if plano.usa.iter().any(|u| disputado(u.0)) {
                // Uma pergunta por compromisso: a mais antiga decide, o resto espera.
                if empatadas.is_empty() {
                    perguntas.push(pergunta(
                        Motivo::Empate,
                        Some(plano.ocorrencia.clone()),
                        plano.usa.first().map(|u| u.2.clone()),
                        plano.usa.iter().map(|u| achado(u.0)).collect(),
                    ));
                }
                empatadas.insert(plano.ocorrencia);
            } else if empatadas.is_empty() {
                saida.push(plano);
            }
        }
        for d in proposta.duvidas {
            if empatadas.contains(&d.ocorrencia) {
                continue;
            }
            let candidatos: Vec<&Candidato> = d
                .candidatos
                .iter()
                .filter(|c| d.motivo == Motivo::Empate || !alheio(c.indice, rec))
                .collect();
            let Some(vigia) = candidatos.first().map(|c| c.vigia.clone()) else {
                continue;
            };
            perguntas.push(pergunta(
                d.motivo,
                Some(d.ocorrencia),
                Some(vigia),
                candidatos.iter().map(|c| achado(c.indice)).collect(),
            ));
        }
    }
    saida
}

// ---------------------------------------------------------------------------------------
// IOF (regra 14)
// ---------------------------------------------------------------------------------------

/// O IOF vale de 3,0% a 4,5% da compra, com esta folga de arredondamento.
const FOLGA_DO_IOF: i64 = 2;

fn e_iof_de_compra(m: &MovimentoDoExtrato) -> bool {
    contem_palavras(&m.descricao, "iof de compra internacional")
}

/// Até quantos dias depois da compra a linha genérica de IOF ainda é dela.
const DIAS_DO_IOF: i64 = 4;

fn na_razao_do_iof(iof: i64, compra: i64) -> bool {
    let (iof, compra) = (iof.abs(), compra.abs());
    iof < compra
        && iof * 1000 >= compra * 30 - FOLGA_DO_IOF * 1000
        && iof * 1000 <= compra * 45 + FOLGA_DO_IOF * 1000
}

/// Os pares (compra, IOF dela) do extrato, por índice: mesma conta e, ou a mesma descrição no
/// mesmo dia (cartão), ou "IOF de compra internacional" até 4 dias depois, com a compra mais
/// próxima cuja razão fecha. Só o par sem outra leitura: um IOF para uma compra, uma compra
/// para um IOF; quem tem duas leituras na compra mais próxima não procura mais longe.
pub(crate) fn pares_de_iof(movimentos: &[MovimentoDoExtrato]) -> BTreeMap<usize, usize> {
    let descricoes: Vec<Vec<String>> = movimentos.iter().map(|m| palavras(&m.descricao)).collect();
    let explicito: Vec<bool> = movimentos.iter().map(e_iof_de_compra).collect();
    let tem_iof = |i: usize| descricoes[i].iter().any(|p| p == "iof");
    let mut do_dia: HashMap<(&str, Data), Vec<usize>> = HashMap::new();
    for (i, m) in movimentos.iter().enumerate() {
        if m.valor.0 < 0 {
            do_dia
                .entry((m.conta_do_extrato.as_str(), m.data))
                .or_default()
                .push(i);
        }
    }
    let iofs: Vec<usize> = (0..movimentos.len())
        .filter(|&i| {
            let m = &movimentos[i];
            m.valor.0 < 0 && (explicito[i] || (!tem_iof(i) && m.tipo == "compra"))
        })
        .collect();
    let mut pares: BTreeMap<usize, usize> = BTreeMap::new();
    let mut resolvidos: HashSet<usize> = HashSet::new();
    for dias in 0..=DIAS_DO_IOF {
        let mut leituras: Vec<(usize, usize)> = Vec::new();
        for &i in iofs.iter().filter(|i| !resolvidos.contains(i)) {
            if dias > 0 && !explicito[i] {
                continue;
            }
            let iof = &movimentos[i];
            let chave = (iof.conta_do_extrato.as_str(), iof.data.somar_dias(-dias));
            for &p in do_dia.get(&chave).into_iter().flatten() {
                let mesma = movimentos[p].tipo == "compra" && descricoes[p] == descricoes[i];
                if p != i
                    && !tem_iof(p)
                    && !pares.contains_key(&p)
                    && (explicito[i] || mesma)
                    && na_razao_do_iof(iof.valor.0, movimentos[p].valor.0)
                {
                    leituras.push((p, i));
                }
            }
        }
        let mut das_compras: HashMap<usize, usize> = HashMap::new();
        let mut dos_iofs: HashMap<usize, usize> = HashMap::new();
        for &(p, i) in &leituras {
            *das_compras.entry(p).or_default() += 1;
            *dos_iofs.entry(i).or_default() += 1;
        }
        for (p, i) in leituras {
            resolvidos.insert(i);
            if das_compras[&p] == 1 && dos_iofs[&i] == 1 {
                pares.insert(p, i);
            }
        }
    }
    pares
}

/// O extrato com o IOF dentro da compra.
struct Juntado {
    movimentos: Vec<MovimentoDoExtrato>,
    /// Compra sem conciliação nenhuma: o que ela e o IOF valem em separado.
    somados: HashMap<String, (MovimentoDoExtrato, MovimentoDoExtrato)>,
    /// (compra já conciliada, o IOF que ainda falta acompanhá-la).
    atrasados: Vec<(String, MovimentoDoExtrato)>,
}

fn juntar_iof(e: &EntradaDaRodada) -> Juntado {
    let conciliado: HashSet<&str> = e
        .conciliacoes
        .iter()
        .filter(|c| c.confirmada)
        .map(|c| c.movimento.as_str())
        .collect();
    let mut movimentos = e.movimentos.clone();
    let mut somados = HashMap::new();
    let mut atrasados = Vec::new();
    let mut fora = HashSet::new();
    for (p, i) in pares_de_iof(&e.movimentos) {
        let (compra, iof) = (&e.movimentos[p], &e.movimentos[i]);
        if conciliado.contains(iof.movimento.as_str()) {
            continue;
        }
        fora.insert(i);
        if conciliado.contains(compra.movimento.as_str()) {
            atrasados.push((compra.movimento.clone(), iof.clone()));
        } else {
            movimentos[p].valor = Centavos(compra.valor.0 + iof.valor.0);
            somados.insert(compra.movimento.clone(), (compra.clone(), iof.clone()));
        }
    }
    let mut n = 0;
    movimentos.retain(|_| {
        n += 1;
        !fora.contains(&(n - 1))
    });
    Juntado {
        movimentos,
        somados,
        atrasados,
    }
}

/// Desfaz a soma no que vai ser gravado (cada linha é uma conciliação) e põe o IOF atrasado
/// junto da compra dele.
fn separar_iof(e: &EntradaDaRodada, juntado: &Juntado, rodada: &mut Rodada) {
    let mut da_compra: HashMap<&str, i64> = HashMap::new();
    let mut acoes = Vec::new();
    for acao in rodada.acoes.drain(..) {
        let Acao::Conciliar {
            ref ocorrencia,
            ref movimento,
            valor,
            ref vigia,
            ..
        } = acao
        else {
            acoes.push(acao);
            continue;
        };
        let Some((compra, iof)) = juntado.somados.get(movimento) else {
            acoes.push(acao);
            continue;
        };
        let ja = da_compra.entry(compra.movimento.as_str()).or_default();
        let parte = valor.0.min(compra.valor.0.abs() - *ja).max(0);
        *ja += parte;
        for (m, quanto) in [(compra, parte), (iof, valor.0 - parte)] {
            if quanto > 0 {
                acoes.push(Acao::Conciliar {
                    ocorrencia: ocorrencia.clone(),
                    movimento: m.movimento.clone(),
                    valor: Centavos(quanto),
                    data: m.data,
                    vigia: vigia.clone(),
                });
            }
        }
    }
    for (compra, iof) in &juntado.atrasados {
        // A ocorrência que levou a maior parte da compra.
        let Some(dona) = e
            .conciliacoes
            .iter()
            .filter(|c| c.confirmada && c.movimento == *compra)
            .max_by(|a, b| a.valor.cmp(&b.valor).then(b.ocorrencia.cmp(&a.ocorrencia)))
        else {
            continue;
        };
        if e.inicio.is_some_and(|i| iof.data < i) || recusado(e, &dona.ocorrencia, &iof.movimento) {
            continue;
        }
        acoes.push(Acao::Conciliar {
            ocorrencia: dona.ocorrencia.clone(),
            movimento: iof.movimento.clone(),
            valor: Centavos(iof.valor.0.abs()),
            data: iof.data,
            vigia: "iof".to_owned(),
        });
    }
    rodada.acoes = acoes;
}

// ---------------------------------------------------------------------------------------
// A rodada
// ---------------------------------------------------------------------------------------

/// Uma rodada dos vigias. Pura: sem banco, relógio ou rede.
pub fn avaliar(entrada: &EntradaDaRodada) -> Rodada {
    let juntado = juntar_iof(entrada);
    let e = EntradaDaRodada {
        movimentos: juntado.movimentos.clone(),
        ..entrada.clone()
    };
    let mut rodada = avaliar_juntada(&e, &entrada.movimentos);
    separar_iof(entrada, &juntado, &mut rodada);
    rodada
}

/// A rodada sobre o extrato já com o IOF dentro da compra; `brutos` é o extrato como veio.
fn avaliar_juntada(e: &EntradaDaRodada, brutos: &[MovimentoDoExtrato]) -> Rodada {
    let usos = usos(e);
    let por_compromisso = vigiadas(e);
    let excluidos = tipos_excluidos();
    let mut rodada = Rodada::default();

    // Banco.
    let propostas: Vec<(&str, Proposta)> = por_compromisso
        .iter()
        .map(|(rec, lista)| (*rec, propor_banco(e, &usos, lista, &excluidos)))
        .collect();
    let planos = arbitrar(
        propostas,
        |i| Achado::Movimento(e.movimentos[i].clone()),
        &mut rodada.perguntas,
    );
    let mut a_conciliar: HashMap<IdOcorrencia, Vec<(usize, i64)>> = HashMap::new();
    for p in planos {
        for (i, valor, vigia) in p.usa {
            let m = &e.movimentos[i];
            a_conciliar
                .entry(p.ocorrencia.clone())
                .or_default()
                .push((i, valor));
            rodada.acoes.push(Acao::Conciliar {
                ocorrencia: p.ocorrencia.clone(),
                movimento: m.movimento.clone(),
                valor: Centavos(valor),
                data: m.data,
                vigia,
            });
        }
    }

    // Banco e pago informado discordam (regra 8).
    for v in por_compromisso.values().flatten() {
        let o = v.ocorrencia;
        let vigias: Vec<&Vigia> =
            ativos_do_banco(vigentes(&e.vigias, &o.id.recorrente, o.id.competencia)).collect();
        let Some(informado) = o.pago_informado else {
            continue;
        };
        if vigias.is_empty() {
            continue;
        }
        let novos = a_conciliar.get(&o.id).map_or(&[][..], Vec::as_slice);
        let total = usos.por_ocorrencia.get(&o.id).copied().unwrap_or(0)
            + novos.iter().map(|x| x.1).sum::<i64>();
        if total == 0 || total == informado.0 || aberta_no_banco(o, total, faixa_dos(&vigias)) {
            continue;
        }
        let mut achados: Vec<Achado> = e
            .conciliacoes
            .iter()
            .filter(|c| c.confirmada && c.ocorrencia == o.id)
            .filter_map(|c| e.movimentos.iter().find(|m| m.movimento == c.movimento))
            .map(|m| Achado::Movimento(m.clone()))
            .collect();
        achados.extend(
            novos
                .iter()
                .map(|(i, _)| Achado::Movimento(e.movimentos[*i].clone())),
        );
        rodada.perguntas.push(pergunta(
            Motivo::Divergencia,
            Some(o.id.clone()),
            vigias.first().map(|v| v.id.clone()),
            achados,
        ));
    }

    // Documentos: a prova e a cobrança se ligam à parte.
    for comprova in [true, false] {
        let propostas: Vec<(&str, Proposta)> = por_compromisso
            .iter()
            .map(|(rec, lista)| (*rec, propor_documentos(e, lista, comprova)))
            .collect();
        let planos = arbitrar(
            propostas,
            |i| Achado::Documento(e.documentos[i].clone()),
            &mut rodada.perguntas,
        );
        for p in planos {
            let ocorrencia = e.ocorrencias.iter().find(|o| o.id == p.ocorrencia);
            for (i, _, vigia) in p.usa {
                let d = &e.documentos[i];
                // Comprovante sem o débito ainda (regra 12): informa o pagamento.
                let informar = d
                    .valor
                    .filter(|_| {
                        d.comprova_pagamento
                            && !a_conciliar.contains_key(&p.ocorrencia)
                            && ocorrencia.is_some_and(|o| {
                                o.pago_informado.is_none() && o.conciliado.is_none()
                            })
                    })
                    .map(|v| (Centavos(v.0.abs()), dia_do_documento(d, e.hoje)));
                rodada.acoes.push(Acao::Vincular {
                    ocorrencia: p.ocorrencia.clone(),
                    sha256: d.sha256.clone(),
                    vigia,
                    informar,
                });
            }
        }
    }

    let provas = comprovantes_de_debito(e, &mut rodada);
    perguntas_de_rascunho(e, brutos, &mut rodada.perguntas);
    sem_dono(e, &provas, &mut rodada.perguntas);
    rodada.perguntas.retain(|p| !e.respondidas.contains(&p.id));
    let mut vistas = HashSet::new();
    rodada.perguntas.retain(|p| vistas.insert(p.id.clone()));
    rodada
}

/// Regra 9: uma pergunta por vigia em rascunho, só se o compromisso tem ocorrência no ciclo.
fn perguntas_de_rascunho(
    e: &EntradaDaRodada,
    brutos: &[MovimentoDoExtrato],
    perguntas: &mut Vec<Pergunta>,
) {
    let mut vistos: HashSet<(&str, &str)> = HashSet::new();
    let (inicio, fim) = e.ciclo;
    for o in e.ocorrencias.iter().filter(|o| {
        inicio <= o.vencimento
            && o.vencimento <= fim
            && !o.suprimida()
            && o.estado != EstadoDaOcorrencia::Dispensada
    }) {
        for v in vigentes(&e.vigias, &o.id.recorrente, o.id.competencia)
            .iter()
            .filter(|v| v.estado == EstadoDoVigia::Rascunho)
        {
            if !vistos.insert((&o.id.recorrente, &v.id)) {
                continue;
            }
            perguntas.push(Pergunta {
                // Pelo compromisso, e não pelo mês: descartar vale para sempre.
                id: id_da_pergunta(Motivo::Rascunho, &o.id.recorrente, &v.id, &[]),
                motivo: Motivo::Rascunho,
                ocorrencia: Some(o.id.clone()),
                vigia: Some(v.id.clone()),
                achados: Vec::new(),
                pre_teste: Some(pre_testar(
                    &o.id.recorrente,
                    vigentes(&e.vigias, &o.id.recorrente, o.id.competencia),
                    &e.vigias,
                    &e.historico,
                    brutos,
                )),
            });
        }
    }
}

/// Regra 13: liga à ocorrência do débito o comprovante que o prova e devolve os documentos
/// que, por provarem um débito, não são Sem dono. Cada movimento prova um documento só.
fn comprovantes_de_debito(e: &EntradaDaRodada, rodada: &mut Rodada) -> HashSet<String> {
    // Os documentos que a rodada já liga ou pergunta.
    let mut tratados: HashSet<&str> = e.vinculados.iter().map(|v| v.sha256.as_str()).collect();
    for a in &rodada.acoes {
        if let Acao::Vincular { sha256, .. } = a {
            tratados.insert(sha256);
        }
    }
    for p in &rodada.perguntas {
        tratados.extend(p.achados.iter().map(Achado::chave));
    }
    let mut documentos: Vec<&DocumentoAchado> = e
        .documentos
        .iter()
        .filter(|d| d.comprova_pagamento && !tratados.contains(d.sha256.as_str()))
        .collect();
    documentos.sort_by(|a, b| a.sha256.cmp(&b.sha256));

    let mut tomados: HashSet<&str> = HashSet::new();
    let mut ocorrencias: HashSet<IdOcorrencia> = e
        .vinculados
        .iter()
        .filter(|v| v.comprova)
        .filter_map(|v| v.ocorrencia.clone())
        .collect();
    for a in &rodada.acoes {
        if let Acao::Vincular {
            ocorrencia, sha256, ..
        } = a
            && e.documentos
                .iter()
                .any(|d| d.sha256 == *sha256 && d.comprova_pagamento)
        {
            ocorrencias.insert(ocorrencia.clone());
        }
    }
    let mut provas = HashSet::new();
    let mut ligacoes = Vec::new();
    for d in documentos {
        let (Some(valor), Some(data)) = (d.valor, d.data) else {
            continue;
        };
        let mut debitos = e.movimentos.iter().filter(|m| {
            m.valor.0 < 0
                && m.valor.0.unsigned_abs() == valor.0.unsigned_abs()
                && m.data.dias_ate(data).abs() <= 1
        });
        let (Some(m), None) = (debitos.next(), debitos.next()) else {
            continue;
        };
        // A conciliação que já existe ou a que esta rodada vai fazer.
        let dono = e
            .conciliacoes
            .iter()
            .filter(|c| c.confirmada && c.movimento == m.movimento)
            .map(|c| (c.ocorrencia.clone(), "debito".to_owned()))
            .chain(rodada.acoes.iter().filter_map(|a| match a {
                Acao::Conciliar {
                    ocorrencia,
                    movimento,
                    vigia,
                    ..
                } if *movimento == m.movimento => Some((ocorrencia.clone(), vigia.clone())),
                _ => None,
            }))
            .min_by(|a, b| a.0.cmp(&b.0));
        let Some((ocorrencia, vigia)) = dono else {
            // Acompanha o movimento quando ele achar dono.
            if tomados.insert(&m.movimento) {
                provas.insert(d.sha256.clone());
            }
            continue;
        };
        // Um vigia de documento de outro compromisso o reivindica: não se decide aqui.
        let mut reivindicam = e
            .vigias
            .iter()
            .filter(|v| v.vigias.iter().any(|v| identidade_do_documento(v, d)))
            .map(|v| v.recorrente.as_str())
            .peekable();
        let alheio =
            reivindicam.peek().is_some() && !reivindicam.any(|r| r == ocorrencia.recorrente);
        if alheio
            || recusado(e, &ocorrencia, &d.sha256)
            || ocorrencias.contains(&ocorrencia)
            || !tomados.insert(&m.movimento)
        {
            continue;
        }
        ocorrencias.insert(ocorrencia.clone());
        provas.insert(d.sha256.clone());
        ligacoes.push(Acao::Vincular {
            ocorrencia,
            sha256: d.sha256.clone(),
            vigia,
            informar: None,
        });
    }
    rodada.acoes.extend(ligacoes);
    provas
}

/// Regra 11.
fn sem_dono(e: &EntradaDaRodada, provas: &HashSet<String>, perguntas: &mut Vec<Pergunta>) {
    let ligados: HashSet<&str> = e.vinculados.iter().map(|v| v.sha256.as_str()).collect();
    for d in &e.documentos {
        let financeiro = d.valor.is_some() || d.vencimento.is_some() || d.comprova_pagamento;
        let interessa = if d.tipo.trim().is_empty() {
            d.canal_filtrado && interessa_sem_padrao(d)
        } else {
            financeiro
        };
        // Sem data nenhuma não se sabe se é do acompanhamento: não se pergunta.
        let fora = d
            .data
            .or(d.chegou)
            .is_none_or(|data| e.inicio.is_some_and(|i| data < i));
        // Só reivindica o vigia que vai agir: o ativo, e não num par recusado. O rascunho só
        // cobre o documento enquanto a pergunta dele está na tela.
        let reivindicado = e.vigias.iter().any(|lista| {
            let recusado = e
                .recusas
                .iter()
                .any(|r| r.recorrente == lista.recorrente && r.achado == d.sha256);
            !recusado
                && lista.vigias.iter().any(|v| {
                    let vale = v.estado == EstadoDoVigia::Ativo
                        || perguntas.iter().any(|p| {
                            p.motivo == Motivo::Rascunho
                                && p.vigia.as_deref() == Some(&v.id)
                                && !e.respondidas.contains(&p.id)
                        });
                    vale && identidade_do_documento(v, d)
                })
        });
        if interessa
            && !fora
            && !reivindicado
            && !provas.contains(&d.sha256)
            && !ligados.contains(d.sha256.as_str())
        {
            perguntas.push(pergunta(
                Motivo::SemDono,
                None,
                None,
                vec![Achado::Documento(d.clone())],
            ));
        }
    }
}

// ---------------------------------------------------------------------------------------
// Luzes
// ---------------------------------------------------------------------------------------

/// A luz do banco sem prova achada: cega quando a conta do vigia (ou, sem conta, toda fonte
/// de banco; com uma conta que nenhuma coleta mostra, alguma delas) está sem dado há mais de 2
/// dias. Sem saber das coletas, não se inventa cegueira.
fn luz_sem_prova(conta: Option<&str>, coletas: Option<&[ColetaDaFonte]>, hoje: Data) -> LuzDaProva {
    let bancos: Vec<&ColetaDaFonte> = coletas
        .unwrap_or_default()
        .iter()
        .filter(|c| {
            c.fonte == "pluggy" || c.fonte.starts_with("pluggy:") || c.conta_do_extrato.is_some()
        })
        .collect();
    let da_conta: Vec<&ColetaDaFonte> = bancos
        .iter()
        .copied()
        .filter(|c| {
            conta.is_some_and(|conta| {
                c.conta_do_extrato
                    .as_deref()
                    .is_some_and(|x| normalizar(x).trim() == normalizar(conta).trim())
            })
        })
        .collect();
    // A conta do vigia que nenhuma coleta mostra: vale a fonte mais parada, para não esconder
    // uma conta sem dado atrás de outra em dia.
    let sumida = conta.is_some() && da_conta.is_empty();
    let consideradas = if da_conta.is_empty() {
        bancos
    } else {
        da_conta
    };
    if consideradas.is_empty() {
        return LuzDaProva::Procurando;
    }
    let datas = consideradas.iter().filter_map(|c| c.dado_ate);
    let ate = if sumida { datas.min() } else { datas.max() };
    match ate.map(|s| Data::de_instante_em_sao_paulo(s).dias_ate(hoje)) {
        None => LuzDaProva::Cega { dias: None },
        Some(dias) if dias > DIAS_ATE_CEGAR => LuzDaProva::Cega {
            dias: u32::try_from(dias).ok(),
        },
        Some(_) => LuzDaProva::Procurando,
    }
}

/// As duas luzes de uma ocorrência. `vigias` são os vigentes na competência dela; `pago` e
/// `documentado` dizem se a prova já foi achada.
pub fn luzes_da_ocorrencia(
    vigias: &[Vigia],
    pago: bool,
    documentado: bool,
    coletas: Option<&[ColetaDaFonte]>,
    hoje: Data,
) -> Luzes {
    let banco = if pago {
        LuzDaProva::Achou
    } else {
        match ativos_do_banco(vigias).next() {
            Some(Vigia {
                procura: Procura::Banco { conta, .. },
                ..
            }) => luz_sem_prova(conta.as_deref(), coletas, hoje),
            _ => LuzDaProva::SemVigia,
        }
    };
    let documento = if documentado {
        LuzDaProva::Achou
    } else if vigias
        .iter()
        .any(|v| v.estado == EstadoDoVigia::Ativo && matches!(v.procura, Procura::Documento { .. }))
    {
        LuzDaProva::Procurando
    } else {
        LuzDaProva::SemVigia
    };
    Luzes { banco, documento }
}

// ---------------------------------------------------------------------------------------
// Pré-teste e rascunhos
// ---------------------------------------------------------------------------------------

/// Dois vigias do banco que procuram a mesma pessoa, em contas que se cruzam e com faixas que
/// se sobrepõem.
fn disputam(a: &Vigia, b: &Vigia) -> bool {
    let (
        Procura::Banco {
            conta: conta_a,
            quem: a_quem,
        },
        Procura::Banco {
            conta: conta_b,
            quem: b_quem,
        },
    ) = (&a.procura, &b.procura)
    else {
        return false;
    };
    let igual = |x: &Option<String>, y: &Option<String>| {
        x.as_deref()
            .zip(y.as_deref())
            .is_some_and(|(x, y)| palavras(x) == palavras(y))
    };
    let mesma_conta = conta_a.is_none() || conta_b.is_none() || igual(conta_a, conta_b);
    let sobrepostas = match (a.faixa, b.faixa) {
        (Some(x), Some(y)) => x.de <= y.ate && y.de <= x.ate,
        _ => true,
    };
    mesma_conta
        && sobrepostas
        && (igual(&a_quem.doc, &b_quem.doc)
            || igual(&a_quem.nome, &b_quem.nome)
            || igual(&a_quem.texto, &b_quem.texto))
}

/// Roda os vigias do banco de um compromisso, juntos, sobre os meses já pagos: em quantos eles
/// achariam o pagamento certo. `historico` e `outros` são os de todos os compromissos: o que é
/// de outro mês deste não é candidato, mas o que é de outro compromisso, ou de ninguém, é; e
/// quem disputa a mesma identidade com outro compromisso não é certeiro.
pub fn pre_testar(
    recorrente: &str,
    vigias: &[Vigia],
    outros: &[VigiasDoCompromisso],
    historico: &[Paga],
    movimentos: &[MovimentoDoExtrato],
) -> PreTeste {
    let iofs: HashMap<usize, usize> = pares_de_iof(movimentos).into_iter().collect();
    let sao_iof: HashSet<usize> = iofs.values().copied().collect();
    let ids_de_iof: HashSet<&str> = sao_iof
        .iter()
        .map(|&i| movimentos[i].movimento.as_str())
        .collect();
    let mut dele: Vec<&Paga> = historico
        .iter()
        .filter(|p| p.ocorrencia.recorrente == recorrente)
        .filter(|p| !ids_de_iof.contains(p.movimento.as_str()))
        .filter(|p| {
            let m = movimentos.iter().find(|m| m.movimento == p.movimento);
            !m.is_some_and(e_iof_de_compra)
        })
        .collect();
    dele.sort_by_key(|p| (p.vencimento, &p.movimento));
    let mut por_mes: Vec<(Competencia, Vec<&Paga>)> = Vec::new();
    for p in &dele {
        match por_mes.last_mut() {
            Some((c, pagas)) if *c == p.ocorrencia.competencia => pagas.push(p),
            _ => por_mes.push((p.ocorrencia.competencia, vec![p])),
        }
    }
    let excluidos = tipos_excluidos();
    let mut teste = PreTeste {
        meses: 0,
        achados: 0,
        empates: 0,
        faltaram: Vec::new(),
    };
    let mut anterior: Option<Data> = None;
    for (competencia, pagas) in por_mes {
        let vencimento = pagas[0].vencimento;
        let um_mes = um_mes_antes(vencimento);
        let mut desde = anterior.map_or(um_mes, |a: Data| a.somar_dias(1).max(um_mes));
        anterior = Some(vencimento);
        // Pago adiantado ou atrasado: a janela estica até o pagamento.
        desde = pagas.iter().map(|p| p.data).fold(desde, Data::min);
        let ultimo = pagas.iter().map(|p| p.data).max().unwrap_or(vencimento);
        let ate = ultimo.max(vencimento).somar_dias(FOLGA_DO_DOCUMENTO);
        let sinal = movimentos
            .iter()
            .find(|m| m.movimento == pagas[0].movimento)
            .map(|m| m.valor.0 > 0);
        let de_outro_mes: HashSet<&str> = dele
            .iter()
            .filter(|p| p.ocorrencia.competencia != competencia)
            .map(|p| p.movimento.as_str())
            .filter(|m| !pagas.iter().any(|p| p.movimento == *m))
            .collect();
        let candidatos: Vec<&MovimentoDoExtrato> = movimentos
            .iter()
            .enumerate()
            .filter(|(n, m)| {
                let iof = iofs.get(n).map_or(0, |&i| movimentos[i].valor.0.abs());
                let valor = Centavos(m.valor.0.abs() + iof);
                !sao_iof.contains(n)
                    && desde <= m.data
                    && m.data <= ate
                    && !excluidos.contains(&m.tipo)
                    && sinal.is_none_or(|s| (m.valor.0 > 0) == s)
                    && !de_outro_mes.contains(m.movimento.as_str())
                    && vigias.iter().any(|v| {
                        v.faixa.is_none_or(|f| f.contem(valor)) && identidade_do_movimento(v, m)
                    })
            })
            .map(|(_, m)| m)
            .collect();
        teste.meses += 1;
        // Vários débitos do próprio mês são o pagamento em partes (regra 6), não um empate.
        let todos_do_mes = candidatos
            .iter()
            .all(|m| pagas.iter().any(|p| p.movimento == m.movimento));
        match candidatos.as_slice() {
            [_, ..] if todos_do_mes => teste.achados += 1,
            [_, _, ..] => teste.empates += 1,
            _ => teste.faltaram.push(competencia),
        }
    }
    let disputado = outros
        .iter()
        .filter(|o| o.recorrente != recorrente)
        .flat_map(|o| &o.vigias)
        .any(|o| vigias.iter().any(|v| disputam(v, o)));
    if disputado {
        teste.empates = teste.empates.max(teste.meses);
    }
    teste
}

/// Palavras de extrato que não identificam ninguém.
const PALAVRAS_GENERICAS: &[&str] = &[
    "pix",
    "enviado",
    "recebido",
    "enviada",
    "recebida",
    "pagamento",
    "pagto",
    "pgto",
    "transferencia",
    "debito",
    "credito",
    "compra",
    "boleto",
    "ted",
    "doc",
    "de",
    "da",
    "do",
    "para",
    "automatico",
    "conta",
    "em",
];

/// Siglas de país no fim do descritor do cartão.
const PAISES: &[&str] = &[
    "bra", "usa", "nld", "gbr", "irl", "prt", "esp", "fra", "deu", "lux", "can", "che", "sgp",
    "arg", "chn", "hkg", "est", "swe", "isr",
];

/// Quem a descrição diz que é, sem cidade, país nem número: o primeiro bloco do descritor (o
/// cartão separa nome, cidade e país por colunas), até o primeiro número. Continua sendo uma
/// sequência de palavras da descrição, que é o que o vigia compara. `None` se só há palavras
/// genéricas.
fn texto_da_descricao(descricao: &str) -> Option<String> {
    let bloco = descricao.trim().split("  ").next().unwrap_or_default();
    let tem_numero = |p: &String| p.chars().any(|c| c.is_ascii_digit());
    let mut quem: Vec<String> = palavras(bloco)
        .into_iter()
        .skip_while(tem_numero)
        .take_while(|p| !tem_numero(p))
        .collect();
    while quem.len() > 1 && quem.last().is_some_and(|p| PAISES.contains(&p.as_str())) {
        quem.pop();
    }
    quem.iter()
        .any(|p| p.len() > 2 && !PALAVRAS_GENERICAS.contains(&p.as_str()))
        .then(|| quem.join(" "))
}

fn comeca_com(texto: &str, inicio: &str) -> bool {
    texto
        .strip_prefix(inicio)
        .is_some_and(|resto| resto.is_empty() || resto.starts_with(' '))
}

/// Por quem se reconhece um pagamento: documento, senão nome, senão o texto.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Identidade {
    Documento(String),
    Nome(String),
    Texto(String),
}

fn identidade_do_pagamento(m: &MovimentoDoExtrato) -> Option<Identidade> {
    let digitos = |t: &Option<String>| {
        t.as_deref()
            .map(padrao_do_documento)
            .and_then(|p| p.into_iter().collect::<Option<String>>())
            .filter(|d| !d.is_empty())
    };
    let nome = || {
        m.contraparte
            .as_deref()
            .map(|c| palavras(c).join(" "))
            .filter(|c| !c.is_empty())
    };
    digitos(&m.contraparte_doc)
        .or_else(|| digitos(&m.cnpj_do_comerciante))
        .map(Identidade::Documento)
        .or_else(|| nome().map(Identidade::Nome))
        .or_else(|| texto_da_descricao(&m.descricao).map(Identidade::Texto))
}

/// Um pagamento provado, já com o IOF dele.
struct Provado<'a> {
    paga: &'a Paga,
    movimento: &'a MovimentoDoExtrato,
    valor: i64,
}

/// Junta os pagamentos por identidade. Quem só tem texto entra no grupo que mostra o mesmo
/// texto com documento ou nome; textos em que um é o começo do outro são o mesmo.
fn agrupar<'a>(provados: Vec<Provado<'a>>) -> BTreeMap<Identidade, Vec<Provado<'a>>> {
    let com_identidade: Vec<(Identidade, Option<String>, Provado<'a>)> = provados
        .into_iter()
        .filter_map(|p| {
            let quem = identidade_do_pagamento(p.movimento)?;
            Some((quem, texto_da_descricao(&p.movimento.descricao), p))
        })
        .collect();
    let de_texto: BTreeMap<String, Identidade> = com_identidade
        .iter()
        .filter(|(quem, ..)| !matches!(quem, Identidade::Texto(_)))
        .filter_map(|(quem, texto, _)| Some((texto.clone()?, quem.clone())))
        .collect();
    let textos: BTreeSet<String> = com_identidade
        .iter()
        .filter_map(|(quem, ..)| match quem {
            Identidade::Texto(t) => Some(t.clone()),
            _ => None,
        })
        .collect();
    let mut grupos: BTreeMap<Identidade, Vec<Provado<'a>>> = BTreeMap::new();
    for (quem, _, provado) in com_identidade {
        let quem = match quem {
            Identidade::Texto(t) => de_texto.get(&t).cloned().unwrap_or_else(|| {
                let curto = textos.iter().find(|c| comeca_com(&t, c)).cloned();
                Identidade::Texto(curto.unwrap_or(t))
            }),
            outra => outra,
        };
        grupos.entry(quem).or_default().push(provado);
    }
    grupos
}

/// Descrição de IOF, ou a mesma descrição de outro pagamento do dia valendo a razão do IOF
/// dele, no extrato ou no que foi conciliado (que pode estar noutra moeda que a do extrato).
fn cara_de_iof(
    paga: &Paga,
    m: &MovimentoDoExtrato,
    outros: &[(&Paga, &MovimentoDoExtrato)],
) -> bool {
    let descricao = palavras(&m.descricao);
    descricao.iter().any(|p| p == "iof")
        || outros.iter().any(|(p, o)| {
            o.data == m.data
                && (na_razao_do_iof(m.valor.0, o.valor.0)
                    || na_razao_do_iof(paga.valor.0, p.valor.0))
                && palavras(&o.descricao) == descricao
        })
}

/// Os rascunhos de vigia do banco de um compromisso, das conciliações passadas dele: um por
/// quem recebeu em 2 meses ou mais (ou o único, com 2 pagamentos), com a faixa de 10% ou R$ 5
/// de folga, o que for maior. `historico` é de um compromisso só.
pub fn rascunhos_do_historico(historico: &[Paga], movimentos: &[MovimentoDoExtrato]) -> Vec<Vigia> {
    let iofs: HashMap<usize, usize> = pares_de_iof(movimentos).into_iter().collect();
    let sao_iof: HashSet<usize> = iofs.values().copied().collect();
    let excluidos = tipos_excluidos();
    let do_compromisso: Vec<(&Paga, &MovimentoDoExtrato)> = historico
        .iter()
        .filter_map(|p| Some((p, movimentos.iter().find(|m| m.movimento == p.movimento)?)))
        .collect();
    let mut vistos = HashSet::new();
    let provados: Vec<Provado<'_>> = historico
        .iter()
        .filter_map(|paga| {
            let n = movimentos
                .iter()
                .position(|m| m.movimento == paga.movimento)?;
            // IOF, com par ou sem, não diz quem recebeu; o que o vigia nunca vê não vira um.
            let fora = sao_iof.contains(&n)
                || cara_de_iof(paga, &movimentos[n], &do_compromisso)
                || excluidos.contains(&movimentos[n].tipo);
            if fora || !vistos.insert(n) {
                return None;
            }
            let iof = iofs.get(&n).map_or(0, |&i| movimentos[i].valor.0.abs());
            Some(Provado {
                paga,
                movimento: &movimentos[n],
                valor: paga.valor.0.abs() + iof,
            })
        })
        .collect();
    let grupos = agrupar(provados);
    let unico = grupos.len() == 1;
    grupos
        .into_iter()
        .filter(|(_, pagos)| {
            let meses: BTreeSet<Competencia> = pagos
                .iter()
                .map(|p| p.paga.ocorrencia.competencia)
                .collect();
            meses.len() >= 2 || (unico && pagos.len() >= 2)
        })
        .filter_map(|(identidade, pagos)| rascunho(identidade, &pagos))
        .collect()
}

fn rascunho(identidade: Identidade, pagos: &[Provado<'_>]) -> Option<Vigia> {
    let mut quem = Quem::default();
    match identidade {
        Identidade::Documento(d) => quem.doc = Some(d),
        Identidade::Nome(n) => quem.nome = Some(n),
        Identidade::Texto(t) => quem.texto = Some(t),
    }
    let conta = &pagos.first()?.movimento.conta_do_extrato;
    let conta = (!conta.trim().is_empty()
        && pagos.iter().all(|p| p.movimento.conta_do_extrato == *conta))
    .then(|| conta.clone());
    let menor = pagos.iter().map(|p| p.valor).min()?;
    let maior = pagos.iter().map(|p| p.valor).max()?;
    // 10% ou R$ 5; embaixo, os R$ 5 só até metade do valor, para a faixa não nascer em zero.
    let folga = |v: i64| (v / 10).max(500);
    let faixa = Faixa {
        de: Centavos(menor - (menor / 10).max(500.min(menor / 2))),
        ate: Centavos(maior + folga(maior)),
    };
    let id = format!(
        "vig_{}",
        resumo_curto(&[
            &pagos.first()?.paga.ocorrencia.recorrente,
            quem.doc.as_deref().unwrap_or_default(),
            quem.nome.as_deref().unwrap_or_default(),
            quem.texto.as_deref().unwrap_or_default(),
        ])
    );
    let vigia = Vigia {
        id,
        estado: EstadoDoVigia::Rascunho,
        procura: Procura::Banco { conta, quem },
        faixa: Some(faixa),
    };
    vigia.motivo_de_invalidez().is_none().then_some(vigia)
}
