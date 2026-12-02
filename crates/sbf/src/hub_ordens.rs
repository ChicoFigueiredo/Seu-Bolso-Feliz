//! As ordens à Rita vindas do Chico Hub (spec 18, F2): o processador que a ponte chama numa
//! thread própria, uma ordem por vez, e o formato da resposta guardada na fila.
//!
//! Fluxo de uma ordem: pega a mais antiga em `nova` de `ordem_do_hub` (o campo de busca, a
//! resposta a uma pergunta e a nota de um envio entram pela mesma fila), monta a [`Ordem`] com o
//! "hoje" do dia do envio, entrega ao motor de `sbf_rita::ordens` (provedores do Chaveiro, uma
//! linha em `saida_ia` antes de cada envio, nível Parcial) e marca a ordem `respondida` (com o JSON
//! abaixo) ou `falhou` (com um motivo curto, sem conteúdo). Quem fica pendente de aprovação são as
//! propostas do planejamento; cada uma é presa à revisão da ocorrência (F2-CA-05).
//!
//! Privacidade (D10): do documento só entram o tipo, o nome e o resumo que o reconhecimento
//! guardou na Caixa de entrada, mascarados; o arquivo e o texto completo nunca saem. A resposta
//! guardada e os motivos de falha são frases fixas ou texto já mascarado.

use std::path::{Path, PathBuf};

use rusqlite::OpenFlags;
use sbf_hub::privacidade::mascarar_texto;
use sbf_hub::{Atendimento, ProcessadorDeOrdens};
use sbf_livro::Data;
use sbf_mcp::backup::{Backups, Qual};
use sbf_planejamento::{Banco, OrdemDoHub, PlanejamentoSqlite};
use sbf_reconhecimento::regras::ARQUIVO_DAS_REGRAS;
use sbf_regras::catalogo::Catalogo;
use sbf_rita::ordens::{
    CadeiaDeProvedores, DocumentoDaOrdem, ErroDaOrdem, FerramentasSqlite, NaturezaDaProposta,
    Opcao, Ordem, PadroesDoCofre, PerguntaAberta, RespostaDaOrdem, processar,
};
use serde_json::{Value, json};

/// O que a Tela diz quando não há provedor (R9): o motivo e o que fazer.
pub const SEM_PROVEDOR: &str =
    "a Rita não está configurada (sbf rita ordens chave anthropic|openrouter)";
const SEM_REGISTRO: &str = "o registro do que sai não abriu; nada foi enviado";
const SEM_REGRAS: &str = "o catálogo de regras não abriu; nada foi feito";
const SEM_RESPOSTA: &str = "nenhum provedor respondeu (erro, limite ou tempo esgotado)";
const ORDEM_INVALIDA: &str = "a ordem não pôde ser lida";
const INTERROMPIDA: &str = "a ordem foi interrompida";

/// Como a resposta guardada marca a natureza de cada proposta.
const INDIVIDUAL: &str = "individual";
const EXATA: &str = "exata";
/// O nome antigo, ainda lido de respostas já guardadas.
const EM_LOTE_ANTIGO: &str = "em_lote";
const RASCUNHO: &str = "rascunho";

/// Estados da ordem na fila (além de `nova`).
const EM_ANDAMENTO: &str = "em_andamento";
const RESPONDIDA: &str = "respondida";
const FALHOU: &str = "falhou";

/// Como o processador acha a cadeia de provedores (o Chaveiro, ou um falso nos testes). Lê-se a
/// cada ordem: a chave guardada com o worker rodando vale na ordem seguinte.
pub type FonteDaCadeia = Box<dyn Fn() -> Result<CadeiaDeProvedores, String> + Send>;

/// A cadeia do Chaveiro de verdade: Anthropic, OpenRouter e, se ligado, o `claude -p`.
#[must_use]
pub fn cadeia_do_chaveiro() -> FonteDaCadeia {
    Box::new(|| {
        let chaveiro = sbf_chaveiro::Chaveiro::abrir_na_pasta_padrao()
            .map_err(|_| "o Chaveiro não abriu".to_owned())?;
        let config = sbf_rita::ordens::ConfiguracaoDasOrdens::ler(&chaveiro);
        let guarda: std::sync::Arc<dyn sbf_rita::GuardaDeProvedores> =
            std::sync::Arc::new(chaveiro);
        CadeiaDeProvedores::do_chaveiro(&guarda, &config).map_err(|e| e.to_string())
    })
}

/// O processador sobre o cofre.
pub struct ProcessadorDoCofre {
    cofre: PathBuf,
    cadeia: FonteDaCadeia,
    hoje: Box<dyn Fn() -> Data + Send>,
    recuperou: bool,
    fez_backup: bool,
}

impl std::fmt::Debug for ProcessadorDoCofre {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProcessadorDoCofre").finish_non_exhaustive()
    }
}

impl ProcessadorDoCofre {
    /// O processador do `cofre`. `hoje` dá o dia de São Paulo (injetado nos testes): serve só à
    /// revisão das propostas; o "hoje" da ordem é o dia do envio.
    pub fn novo(
        cofre: PathBuf,
        cadeia: FonteDaCadeia,
        hoje: impl Fn() -> Data + Send + 'static,
    ) -> Self {
        Self {
            cofre,
            cadeia,
            hoje: Box::new(hoje),
            recuperou: false,
            fez_backup: false,
        }
    }

    fn abrir(&self) -> Result<PlanejamentoSqlite, String> {
        let banco = Banco::abrir(self.cofre.join("planejamento.sqlite"))
            .map_err(|_| "o planejamento não abriu".to_owned())?;
        Ok(crate::script::com_calculo(
            PlanejamentoSqlite::novo(banco, crate::mcp::saldos_do_cofre(&self.cofre))
                .com_movimentos(crate::mcp::movimentos_do_cofre(&self.cofre)),
        ))
    }

    /// Uma ordem que ficou `em_andamento` (o worker caiu no meio) volta para a fila: o que ela já
    /// gravou leva a chave da ordem, então refazer não soma duas vezes.
    fn recuperar(&mut self, plano: &mut PlanejamentoSqlite) -> Result<(), String> {
        for o in plano
            .ordens_do_hub_em(EM_ANDAMENTO)
            .map_err(|_| "fila".to_owned())?
        {
            plano
                .marcar_ordem_do_hub(&o.id, "nova", "{}")
                .map_err(|_| "fila".to_owned())?;
        }
        self.recuperou = true;
        Ok(())
    }

    /// A pergunta da Rita de id `pergunta` (`<ordem>-pN`), como a resposta guardada da ordem de
    /// origem a registrou.
    fn pergunta_guardada(&self, pergunta: &str) -> Option<PerguntaAberta> {
        let (origem, _) = pergunta.rsplit_once("-p")?;
        let plano = self.abrir().ok()?;
        let guardada = ler_resposta(plano.ordem_do_hub(origem).ok()??.resposta.as_deref()?);
        guardada
            .perguntas
            .into_iter()
            .find(|q| q.id == pergunta)
            .map(|q| PerguntaAberta {
                id: q.id,
                texto: q.texto,
                opcoes: q
                    .opcoes
                    .into_iter()
                    .map(|(id, rotulo)| Opcao { id, rotulo })
                    .collect(),
            })
    }

    fn montar(&self, o: &OrdemDoHub) -> Ordem {
        let mut ordem = Ordem::nova(o.id.clone(), o.texto.clone(), o.dia_do_envio);
        ordem.ocorrencia.clone_from(&o.ocorrencia);
        ordem.ciclo = o.ciclo.as_deref().and_then(|c| {
            sbf_planejamento::Ciclo::do_nome(c, sbf_planejamento::DiaDeCorte::PADRAO)
        });
        match &o.responde_a {
            // Resposta em texto livre: a pergunta vai como contexto, sem opção escolhida.
            Some((pergunta, opcao)) if opcao.is_empty() => {
                ordem.pergunta_aberta = self.pergunta_guardada(pergunta);
            }
            outra => ordem.responde_a.clone_from(outra),
        }
        ordem.documento = o
            .documento_sha256
            .as_deref()
            .map(|sha| documento_da_ordem(&self.cofre, sha));
        ordem
    }
}

/// Os campos que nunca passam pelo mascaramento de texto porque só a máquina os usa e o motor os
/// tira do que vai ao provedor: o ID do Pix (a chave `pix:<ID>:<ocorrência>`) e o documento
/// (mascarado) do favorecido (para achar o CPF inteiro localmente).
const CAMPOS_SO_LOCAIS: [&str; 2] = ["id_transacao", "documento_favorecido"];
/// Nem entra: o código de autenticação não serve a nada local.
const CAMPO_DESCARTADO: &str = "autenticacao";

/// O que o reconhecimento sabe do documento: tipo, nome, resumo e estado na Caixa de entrada, e
/// os campos que o padrão extraiu (valor em centavos, data, favorecido, ID do Pix...), lidos do
/// catálogo de regras. Texto livre sai mascarado. Sem a linha da caixa, só o hash; um documento
/// protegido ou não reconhecido chega sem campos e com o `estado` dizendo isso.
fn documento_da_ordem(cofre: &Path, sha256: &str) -> DocumentoDaOrdem {
    let mut campos = std::collections::BTreeMap::new();
    if let Ok(c) = rusqlite::Connection::open_with_flags(
        cofre.join("inventario.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) && let Ok(linha) = c.query_row(
        "SELECT tipo, nome, resumo, estado FROM caixa_entrada WHERE content_hash = ?1",
        [sha256],
        |l| {
            Ok((
                l.get::<_, Option<String>>(0)?,
                l.get::<_, Option<String>>(1)?,
                l.get::<_, Option<String>>(2)?,
                l.get::<_, Option<String>>(3)?,
            ))
        },
    ) {
        for (chave, valor) in [("tipo", linha.0), ("nome", linha.1), ("resumo", linha.2)] {
            if let Some(v) = valor.filter(|v| !v.trim().is_empty()) {
                campos.insert(chave.to_owned(), mascarar_texto(&v));
            }
        }
        if let Some(estado) = linha.3.filter(|e| !e.trim().is_empty()) {
            campos.insert("estado".to_owned(), estado);
        }
    }
    campos.extend(campos_do_padrao(cofre, sha256));
    DocumentoDaOrdem {
        sha256: sha256.to_owned(),
        campos,
    }
}

/// Os campos da execução mais recente de um padrão sobre o documento (o catálogo de regras é a
/// fonte). Sem catálogo (ainda não existe) ou sem proposta, nada.
fn campos_do_padrao(cofre: &Path, sha256: &str) -> std::collections::BTreeMap<String, String> {
    use sbf_regras::Valor;
    let mut saida = std::collections::BTreeMap::new();
    let arquivo = cofre.join(ARQUIVO_DAS_REGRAS);
    if !arquivo.is_file() {
        return saida;
    }
    let Ok(catalogo) = Catalogo::abrir(&arquivo) else {
        return saida;
    };
    let Ok(propostas) = catalogo.propostas_da_entrada(sha256) else {
        return saida;
    };
    let Some(achada) = propostas
        .iter()
        .rev()
        .find(|p| !p.conteudo.campos.is_empty())
    else {
        return saida;
    };
    for (nome, campo) in &achada.conteudo.campos {
        if nome == CAMPO_DESCARTADO {
            continue;
        }
        let texto = match &campo.valor {
            Valor::Centavos(n) | Valor::Inteiro(n) => n.to_string(),
            Valor::Data(t) | Valor::Competencia(t) => t.clone(),
            Valor::Texto(t) if CAMPOS_SO_LOCAIS.contains(&nome.as_str()) => t.trim().to_owned(),
            Valor::Texto(t) => mascarar_texto(t.trim()),
            Valor::Booleano(_) => continue,
        };
        if !texto.is_empty() {
            saida.insert(nome.clone(), texto);
        }
    }
    saida
}

/// O JSON guardado em `ordem_do_hub.resposta` quando a ordem foi respondida.
#[must_use]
pub fn resposta_em_json(r: &RespostaDaOrdem) -> Value {
    json!({
        "mensagem": mascarar_texto(&r.mensagem),
        "aplicadas": r.aplicadas.iter().map(|a| json!({
            "alteracao": a.alteracao_id,
            "descricao": mascarar_texto(&a.descricao),
        })).collect::<Vec<_>>(),
        "propostas": r.propostas.iter().map(|p| json!({
            "id": p.proposta_id,
            "descricao": mascarar_texto(&p.descricao),
            "sugeridos": p.sugeridos,
            "natureza": match p.natureza {
                NaturezaDaProposta::Individual => INDIVIDUAL,
                NaturezaDaProposta::Exata => EXATA,
                NaturezaDaProposta::RascunhoDePadrao => RASCUNHO,
            },
        })).collect::<Vec<_>>(),
        "perguntas": r.perguntas.iter().map(|q| json!({
            "id": q.id,
            "texto": mascarar_texto(&q.texto),
            "opcoes": q.opcoes.iter().map(|o| json!({
                "id": o.id,
                "rotulo": mascarar_texto(&o.rotulo),
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "custo": {
            "provedor": r.custo.provedor,
            "modelo": r.custo.modelo,
            "tokens_entrada": r.custo.tokens_entrada,
            "tokens_saida": r.custo.tokens_saida,
            "usou_reserva": r.custo.usou_reserva,
        },
    })
}

/// A resposta guardada, lida de volta: o que a Tela precisa.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RespostaGuardada {
    /// O que a Rita disse (ou o motivo da falha).
    pub mensagem: String,
    /// As propostas: id, descrição e campos sugeridos.
    pub propostas: Vec<PropostaGuardada>,
    /// As perguntas.
    pub perguntas: Vec<PerguntaGuardada>,
}

/// Uma proposta da resposta guardada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropostaGuardada {
    /// O id da proposta no planejamento.
    pub id: String,
    /// O que ela faz.
    pub descricao: String,
    /// Os campos que a Rita sugeriu.
    pub sugeridos: Vec<String>,
    /// Como a Tela a mostra (uma resposta sem a marca é individual).
    pub natureza: NaturezaDaProposta,
}

/// Uma pergunta da resposta guardada.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PerguntaGuardada {
    /// O id da pergunta.
    pub id: String,
    /// O texto.
    pub texto: String,
    /// `(id, rótulo)` de cada opção.
    pub opcoes: Vec<(String, String)>,
}

/// Lê o JSON de [`resposta_em_json`] (ou o de [`falha_em_json`]); o que não entende fica vazio.
#[must_use]
pub fn ler_resposta(texto: &str) -> RespostaGuardada {
    let Ok(v) = serde_json::from_str::<Value>(texto) else {
        return RespostaGuardada::default();
    };
    let s = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let lista = |k: &str| {
        v.get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    RespostaGuardada {
        mensagem: s(&v, "mensagem"),
        propostas: lista("propostas")
            .iter()
            .map(|p| PropostaGuardada {
                id: s(p, "id"),
                descricao: s(p, "descricao"),
                sugeridos: p
                    .get("sugeridos")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default(),
                natureza: match s(p, "natureza").as_str() {
                    EXATA | EM_LOTE_ANTIGO => NaturezaDaProposta::Exata,
                    RASCUNHO => NaturezaDaProposta::RascunhoDePadrao,
                    _ => NaturezaDaProposta::Individual,
                },
            })
            .collect(),
        perguntas: lista("perguntas")
            .iter()
            .map(|q| PerguntaGuardada {
                id: s(q, "id"),
                texto: s(q, "texto"),
                opcoes: q
                    .get("opcoes")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().map(|o| (s(o, "id"), s(o, "rotulo"))).collect())
                    .unwrap_or_default(),
            })
            .collect(),
    }
}

/// O que se guarda quando a ordem falhou: só o motivo curto.
fn falha_em_json(motivo: &str) -> String {
    json!({ "mensagem": motivo }).to_string()
}

fn motivo_do_erro(e: &ErroDaOrdem) -> &'static str {
    match e {
        ErroDaOrdem::Invalida(_) => ORDEM_INVALIDA,
        ErroDaOrdem::SemRegistro(_) => SEM_REGISTRO,
        ErroDaOrdem::Provedor(_) => SEM_RESPOSTA,
        ErroDaOrdem::Interrompida => INTERROMPIDA,
    }
}

impl ProcessadorDeOrdens for ProcessadorDoCofre {
    fn atender_proxima(&mut self) -> Atendimento {
        let Ok(mut plano) = self.abrir() else {
            return Atendimento::Indisponivel;
        };
        if !self.recuperou && self.recuperar(&mut plano).is_err() {
            return Atendimento::Indisponivel;
        }
        let Some(ordem_do_hub) = plano
            .ordens_do_hub_novas()
            .ok()
            .and_then(|v| v.into_iter().next())
        else {
            return Atendimento::SemOrdem;
        };
        let id = ordem_do_hub.id.clone();
        let falhou = |plano: &mut PlanejamentoSqlite, motivo: &str| {
            let _ = plano.marcar_ordem_do_hub(&id, FALHOU, &falha_em_json(motivo));
            Atendimento::NaoAtendida
        };
        // Sem provedor ou sem o registro do que sai, nada é lido nem escrito: a ordem falha com
        // a frase que a Tela mostra.
        let cadeia = match (self.cadeia)() {
            Ok(c) => c,
            Err(_) => return falhou(&mut plano, SEM_PROVEDOR),
        };
        let mut registro = match sbf_rita::abrir_registro(&self.cofre) {
            Ok(r) => r,
            Err(_) => return falhou(&mut plano, SEM_REGISTRO),
        };
        // Backup antes da primeira escrita do processo (o planejamento, e as regras se já existem:
        // o rascunho de padrão da Rita é a única escrita ali); se falha, a ordem espera (nada se
        // escreve).
        if !self.fez_backup {
            let backups = Backups::novo(&self.cofre);
            for (qual, arquivo) in [
                (Qual::Planejamento, "planejamento.sqlite"),
                (Qual::Regras, ARQUIVO_DAS_REGRAS),
            ] {
                let caminho = self.cofre.join(arquivo);
                if caminho.is_file() {
                    backups.registrar(qual, caminho);
                    if backups.antes_de_escrever(qual).is_err() {
                        return Atendimento::Indisponivel;
                    }
                }
            }
            self.fez_backup = true;
        }
        // O catálogo de regras do cofre: de onde sai o ID do Pix dos comprovantes já ligados e
        // onde o rascunho de padrão da Rita é gravado (só rascunho: quem ativa é o usuário, na
        // janela).
        let (mut padroes, ids_do_pix) = match (
            PadroesDoCofre::abrir(&self.cofre),
            Catalogo::abrir(&self.cofre.join(ARQUIVO_DAS_REGRAS)),
        ) {
            (Ok(p), Ok(c)) => (p, c),
            _ => return falhou(&mut plano, SEM_REGRAS),
        };
        if plano.marcar_ordem_do_hub(&id, EM_ANDAMENTO, "{}").is_err() {
            return Atendimento::Indisponivel;
        }
        let ordem = self.montar(&ordem_do_hub);
        let centros = FerramentasSqlite::centros_em_uso(&plano).unwrap_or_default();
        let resultado = {
            let mut ferramentas = FerramentasSqlite::novo(&mut plano, centros)
                .com_ciclo(ordem.ciclo)
                .com_padroes(&mut padroes)
                .com_ids_do_pix(&ids_do_pix);
            processar(&ordem, &mut ferramentas, &cadeia, &mut registro)
        };
        match resultado {
            Ok(resposta) => {
                let hoje = (self.hoje)();
                for p in &resposta.propostas {
                    // Prende a proposta à revisão de agora (já com o que a Rita aplicou).
                    let _ = plano.registrar_proposta_do_hub(&p.proposta_id, Some(&id), hoje);
                }
                let json = resposta_em_json(&resposta).to_string();
                if plano.marcar_ordem_do_hub(&id, RESPONDIDA, &json).is_err() {
                    return Atendimento::Indisponivel;
                }
                Atendimento::Atendida
            }
            Err(e) => falhou(&mut plano, motivo_do_erro(&e)),
        }
    }
}

#[cfg(test)]
mod testes {
    //! As ordens inteiras: Gateway falso, a ponte numa thread, o plano real sobre um cofre de teste
    //! (inventário migrado, planejamento), o processador real e um provedor falso roteirizado.
    //! Dados fictícios.

    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use crate::hub_envio::comum_do_hub as comum;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::Duration;

    use comum::{CLIENT_ID, GatewayFalso, SEGREDO};
    use sbf_hub::falso::RelogioFalso;
    use sbf_hub::{Config, Credenciais, Ponte};
    use sbf_ia::{
        ChamadaDeFerramenta, Consumo, ErroDeIa, FalsoDeConversa, Mensagem, ProvedorDeConversa,
        RespostaDeConversa,
    };
    use sbf_inventario::banco::Inventario;
    use sbf_planejamento::{
        Alteracao, Autor, Centavos, Certeza, Competencia, EstadoDaProposta, Fonte, Frequencia,
        IdOcorrencia, Natureza, NovoRecorrente, OrigemDaOrdem, OrigemDoPagamento, Planejamento,
        Prazo, SemSaldos, Versao,
    };
    use serde_json::{Value, json};

    use super::*;

    /// 2026-12-01 12:30 em São Paulo.
    const MEIO_DIA: i64 = 1_796_139_000_000;
    const DIA: Data = Data {
        ano: 2026,
        mes: 12,
        dia: 1,
    };
    /// 01/12 22:30 em São Paulo (02/12 em UTC): o dia do envio é 01/12.
    const NOITE: &str = "2026-12-02T01:30:00.000Z";
    const RECEBIDA: &str = "Recebida. A resposta da Rita aparece em Propostas.";

    type Passo = Result<RespostaDeConversa, ErroDeIa>;

    fn chamadas(lista: &[(&str, Value)]) -> Passo {
        Ok(RespostaDeConversa {
            texto: None,
            chamadas: lista
                .iter()
                .enumerate()
                .map(|(i, (nome, args))| ChamadaDeFerramenta {
                    id: format!("c{i}"),
                    nome: (*nome).to_owned(),
                    argumentos: args.clone(),
                })
                .collect(),
            consumo: Consumo::default(),
            modelo: "falso-1".into(),
            custo_ausente: false,
        })
    }

    fn fim(texto: &str) -> Passo {
        Ok(RespostaDeConversa {
            texto: Some(texto.to_owned()),
            chamadas: Vec::new(),
            consumo: Consumo::default(),
            modelo: "falso-1".into(),
            custo_ausente: false,
        })
    }

    fn comp(ano: i32, mes: u8) -> Competencia {
        Competencia { ano, mes }
    }

    fn id_dez(rec: &str) -> String {
        format!("{rec}:2026-12")
    }

    fn criar(p: &mut PlanejamentoSqlite, nome: &str, valor: i64, dia: u8, centro: &str) -> String {
        p.aplicar(
            Alteracao::CriarRecorrente {
                recorrente: NovoRecorrente {
                    nome: nome.into(),
                    grupo: "Lar".into(),
                    subgrupo: None,
                    posicao: 1,
                    natureza: Natureza::Saida,
                    prazo: Prazo::SemFim,
                    primeira_versao: Versao {
                        id: String::new(),
                        desde: comp(2026, 12),
                        valor: Some(Centavos(valor)),
                        certeza: Certeza::Confirmado,
                        fonte: Fonte::Usuario,
                        frequencia: Frequencia::Mensal { dia },
                        conta: None,
                        centro: Some(centro.into()),
                        fornecedor: None,
                        categoria: None,
                        nota: None,
                    },
                },
                origem: None,
            },
            Autor::Usuario,
        )
        .expect("criar")
        .alvo
    }

    struct Cenario {
        _raiz: tempfile::TempDir,
        cofre: PathBuf,
        g: GatewayFalso,
        ponte: Ponte,
        parar: Arc<AtomicBool>,
        fio: Option<JoinHandle<()>>,
        provedor: Arc<FalsoDeConversa>,
        rec: String,
    }

    fn abrir_plano(cofre: &Path) -> PlanejamentoSqlite {
        PlanejamentoSqlite::novo(
            Banco::abrir(cofre.join("planejamento.sqlite")).expect("banco"),
            Box::new(SemSaldos),
        )
    }

    /// `com_cadeia`: `false` simula o Chaveiro sem nenhuma chave.
    fn cenario(roteiro: Vec<Passo>, com_cadeia: bool, duas: bool) -> Cenario {
        let raiz = tempfile::tempdir().expect("raiz");
        let cofre = raiz.path().join("cofre");
        std::fs::create_dir_all(&cofre).expect("cofre");
        let mut inv = Inventario::abrir(cofre.join("inventario.sqlite")).expect("abrir");
        inv.migrar(raiz.path().join("copia.sqlite"))
            .expect("migrar");
        drop(inv);
        let mut p = abrir_plano(&cofre);
        let rec = criar(&mut p, "DigitalOcean", 15_000, 5, "Casa");
        if duas {
            criar(&mut p, "DigitalOcean", 9_000, 12, "Casa");
        }
        // O centro LG precisa existir: um compromisso o usa.
        criar(&mut p, "Estacionamento", 5_000, 20, "LG");
        drop(p);

        let provedor = Arc::new(FalsoDeConversa::com_roteiro(roteiro));
        let para_a_cadeia = Arc::clone(&provedor);
        let cadeia: FonteDaCadeia = Box::new(move || {
            if com_cadeia {
                Ok(CadeiaDeProvedores::nova(
                    Arc::clone(&para_a_cadeia) as Arc<dyn ProvedorDeConversa>,
                    None,
                ))
            } else {
                Err("sem chave".to_owned())
            }
        });
        let processador = ProcessadorDoCofre::novo(cofre.clone(), cadeia, || DIA);
        let plano = crate::hub::PlanoDoHubSqlite::novo(cofre.clone(), || DIA);
        let rita = crate::hub::PlanoDoHubSqlite::novo(cofre.clone(), || DIA);
        let g = GatewayFalso::iniciar();
        let ponte = Ponte::nova();
        let parar = Arc::new(AtomicBool::new(false));
        let config = Config {
            base: g.url.clone(),
            plugin: "br.chico.seu-bolso-feliz".to_owned(),
            espera_ms: 300,
            republicar_ms: 15 * 60_000,
            recuo_inicial_ms: 10,
            recuo_maximo_ms: 80,
            arquivo_dos_ciclos: None,
        };
        let (p2, pa) = (ponte.clone(), Arc::clone(&parar));
        let fio = std::thread::spawn(move || {
            p2.rodar_completa(
                config,
                Credenciais::novas(CLIENT_ID, SEGREDO),
                Box::new(plano),
                Some(Box::new(rita)),
                None,
                Some(Box::new(processador)),
                &RelogioFalso::em(MEIO_DIA),
                &pa,
            );
        });
        let c = Cenario {
            _raiz: raiz,
            cofre,
            g,
            ponte,
            parar,
            fio: Some(fio),
            provedor,
            rec,
        };
        assert!(c.g.esperar(15_000, |e| e.telas.contains_key("propostas")));
        c
    }

    impl Cenario {
        fn plano(&self) -> PlanejamentoSqlite {
            abrir_plano(&self.cofre)
        }

        fn ordem(&self, id: &str, texto: &str) -> Value {
            self.g.enfileirar_criada_em(
                id,
                "ciclo-2026-11",
                "ordem",
                &json!({"query": texto}),
                NOITE,
            );
            self.resultado(id)
        }

        fn agir(&self, id: &str, acao: &str, params: &Value) -> Value {
            self.g.enfileirar(id, "propostas", acao, params);
            self.resultado(id)
        }

        fn resultado(&self, id: &str) -> Value {
            assert!(
                self.g.esperar(15_000, |e| e.resultados.contains_key(id)),
                "sem resultado de {id}"
            );
            self.g.resultado(id).unwrap()
        }

        fn tela_tem(&self, trecho: &str) -> bool {
            let trecho = trecho.to_owned();
            self.g.esperar(20_000, move |e| {
                e.telas
                    .get("propostas")
                    .is_some_and(|t| t.to_string().contains(&trecho))
            })
        }

        fn tela_propostas(&self) -> Value {
            self.g.tela("propostas").unwrap()
        }

        /// Os params da primeira ação `acao` da Tela de propostas.
        fn params_de(&self, acao: &str) -> Value {
            fn achar(v: &Value, acao: &str) -> Option<Value> {
                match v {
                    Value::Object(m) => {
                        if m.get("type").and_then(Value::as_str) == Some("action")
                            && m.get("actionId").and_then(Value::as_str) == Some(acao)
                        {
                            return m.get("params").cloned();
                        }
                        m.values().find_map(|x| achar(x, acao))
                    }
                    Value::Array(a) => a.iter().find_map(|x| achar(x, acao)),
                    _ => None,
                }
            }
            achar(&self.tela_propostas(), acao).unwrap_or_else(|| panic!("sem ação {acao}"))
        }

        fn pagamentos(&self, oc: &str) -> Vec<sbf_planejamento::PagamentoInformado> {
            self.plano()
                .pagamentos_informados(&IdOcorrencia::de_texto(oc).unwrap())
                .unwrap()
        }

        fn centro_de_dezembro(&self) -> Option<String> {
            self.plano()
                .proximas(&self.rec, comp(2026, 12), 1, DIA)
                .unwrap()[0]
                .centro
                .clone()
        }

        fn ordem_guardada(&self, id: &str) -> OrdemDoHub {
            self.plano().ordem_do_hub(id).unwrap().expect("a ordem")
        }
    }

    impl Drop for Cenario {
        fn drop(&mut self) {
            self.parar.store(true, Ordering::SeqCst);
            if let Some(f) = self.fio.take() {
                let _ = f.join();
            }
        }
    }

    fn roteiro_da_digitalocean(oc: &str) -> Vec<Passo> {
        vec![
            chamadas(&[("buscar_compromisso", json!({"nome": "DigitalOcean"}))]),
            chamadas(&[("informar_pagamento", json!({"ocorrencia": oc}))]),
            chamadas(&[(
                "propor_mudanca_de_centro",
                json!({"ocorrencia": oc, "centro": "LG"}),
            )]),
            fim("pronto"),
        ]
    }

    /// O id da ocorrência de dezembro do primeiro compromisso: o cenário o cria antes do roteiro,
    /// então o roteiro usa o id previsto (`rec_<hex>` é aleatório): por isso a ordem do cenário é
    /// criar primeiro e montar o roteiro depois.
    fn cenario_com_roteiro(
        roteiro: impl FnOnce(&str, Option<&str>) -> Vec<Passo>,
        duas: bool,
    ) -> Cenario {
        // Cria o cofre com um roteiro vazio, descobre os ids e troca o roteiro do provedor.
        let c = cenario(Vec::new(), true, duas);
        let oc = id_dez(&c.rec);
        let outra = if duas {
            let v = c.plano().visao_para_o_hub(DIA).unwrap();
            v.no_ciclo
                .iter()
                .find(|o| o.nome == "DigitalOcean" && o.id != oc)
                .map(|o| o.id.clone())
        } else {
            None
        };
        for passo in roteiro(&oc, outra.as_deref()) {
            c.provedor.empilhar(passo);
        }
        c
    }

    #[test]
    fn a_ordem_do_celular_aplica_o_pagamento_propoe_o_centro_e_o_aprovar_aplica_uma_vez() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_digitalocean(oc), false);
        let oc = id_dez(&c.rec);
        let r = c.ordem("acao-1", "Paguei a DigitalOcean, coloca no centro LG");
        assert_eq!(r, json!({"ok": true, "message": RECEBIDA}));

        // A Rita aplicou o pagamento (autor rita, no dia do envio) e propôs o centro.
        assert!(c.tela_tem("Aprovar"), "{}", c.tela_propostas());
        let pagos = c.pagamentos(&oc);
        assert_eq!(pagos.len(), 1);
        assert_eq!(pagos[0].valor, Centavos(15_000));
        assert_eq!(pagos[0].data, DIA);
        assert_eq!(pagos[0].autor, Autor::Rita);
        assert_eq!(c.centro_de_dezembro().as_deref(), Some("Casa"), "só propôs");
        let guardada = c.ordem_guardada("busca:acao-1");
        assert_eq!(guardada.estado, "respondida");
        assert_eq!(guardada.dia_do_envio, DIA);
        let plano = c.plano();
        let pendentes = plano.propostas(true).unwrap();
        assert_eq!(pendentes.len(), 1);
        assert!(
            plano.proposta_do_hub(&pendentes[0].id).unwrap().is_some(),
            "revisão presa"
        );
        let tela = c.tela_propostas().to_string();
        assert!(tela.contains("Mudar o centro"), "{tela}");
        assert!(
            tela.contains("Pagamento informado"),
            "aplicada, com Desfazer: {tela}"
        );

        // Aprovar: aplica com autor hub.
        let params = c.params_de("aprovar");
        assert_eq!(params["proposta"], json!(pendentes[0].id));
        let r = c.agir("ap-1", "aprovar", &params);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(c.centro_de_dezembro().as_deref(), Some("LG"));
        let historico = c.plano().historico(None, 50).unwrap();
        assert!(historico.iter().any(|e| e.autor == Autor::Hub));
        let antes = historico.len();
        // O mesmo id outra vez: um efeito só.
        let mesma = c.g.estado().entregues["ap-1"].clone();
        c.g.estado().pendentes.push_back(mesma);
        assert!(c.g.esperar(5000, |e| e.pendentes.is_empty()));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(c.plano().historico(None, 50).unwrap().len(), antes);
        // Outro id, a mesma proposta: já decidida.
        let r = c.agir("ap-2", "aprovar", &params);
        assert_eq!(r["ok"], false);
        assert_eq!(
            c.plano().propostas(false).unwrap()[0].estado,
            EstadoDaProposta::Confirmada
        );
        assert!(
            c.g.esperar(10_000, |e| !e.telas["propostas"]
                .to_string()
                .contains("\"actionId\":\"aprovar\"")),
            "a proposta decidida sai da Tela"
        );
    }

    #[test]
    fn a_ocorrencia_que_mudou_nao_aplica_e_a_proposta_vira_precisa_revisar() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_digitalocean(oc), false);
        let oc = id_dez(&c.rec);
        c.ordem("acao-1", "Paguei a DigitalOcean, coloca no centro LG");
        assert!(c.tela_tem("Aprovar"));
        let params = c.params_de("aprovar");
        // O usuário informa outro pagamento no computador: a ocorrência é outra.
        c.plano()
            .aplicar(
                Alteracao::InformarPagamento {
                    ocorrencia: IdOcorrencia::de_texto(&oc).unwrap(),
                    valor: Centavos(1_000),
                    data: DIA,
                    prova: None,
                    ordem: None,
                    origem: OrigemDoPagamento::Manual,
                },
                Autor::Usuario,
            )
            .unwrap();
        let r = c.agir("ap-1", "aprovar", &params);
        assert_eq!(
            r,
            json!({"ok": false, "message": "A ocorrência mudou; a proposta precisa de nova revisão"})
        );
        assert_eq!(c.centro_de_dezembro().as_deref(), Some("Casa"));
        assert!(c.tela_tem("precisa revisar"));
        assert!(
            !c.tela_propostas()
                .to_string()
                .contains("\"actionId\":\"aprovar\"")
        );
        assert_eq!(
            c.plano().propostas(true).unwrap().len(),
            1,
            "segue pendente"
        );
        // A Tela diz como a ocorrência está agora (o que falta pagar e o centro), sem mandar o usuário
        // de volta à Rita.
        let tela = c.tela_propostas().to_string();
        assert!(tela.contains("agora: nada a pagar, centro Casa"), "{tela}");
        assert!(!tela.contains("peça de novo"), "{tela}");
    }

    #[test]
    fn descartar_encerra_e_desfazer_da_rita_volta_o_pagamento() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_digitalocean(oc), false);
        let oc = id_dez(&c.rec);
        c.ordem("acao-1", "Paguei a DigitalOcean, coloca no centro LG");
        assert!(c.tela_tem("Desfazer"));
        let r = c.agir("ds-1", "descartar", &c.params_de("descartar"));
        assert_eq!(r["ok"], true);
        assert_eq!(
            c.plano().propostas(false).unwrap()[0].estado,
            EstadoDaProposta::Recusada
        );
        assert_eq!(c.centro_de_dezembro().as_deref(), Some("Casa"));

        let r = c.agir("dr-1", "desfazer-rita", &c.params_de("desfazer-rita"));
        assert_eq!(r["ok"], true, "{r}");
        assert!(c.pagamentos(&oc).is_empty());
        assert!(
            c.plano()
                .historico(None, 50)
                .unwrap()
                .iter()
                .any(|e| e.autor == Autor::Hub)
        );
    }

    #[test]
    fn pergunta_escolher_resolve_so_a_opcao_escolhida() {
        let c = cenario_com_roteiro(
            |a, b| {
                let b = b.expect("a outra").to_owned();
                vec![
                    chamadas(&[("buscar_compromisso", json!({"nome": "DigitalOcean"}))]),
                    chamadas(&[(
                        "perguntar",
                        json!({"texto": "Qual DigitalOcean você pagou?", "opcoes": [
                            {"id": a, "rotulo": "vence 05/12, R$ 150,00"},
                            {"id": b, "rotulo": "vence 12/12, R$ 90,00"},
                        ]}),
                    )]),
                    // A segunda ordem (a resposta à pergunta).
                    chamadas(&[("informar_pagamento", json!({"ocorrencia": b}))]),
                    fim("pronto"),
                ]
            },
            true,
        );
        let a = id_dez(&c.rec);
        c.ordem("acao-1", "Paguei a DigitalOcean");
        assert!(c.tela_tem("Qual DigitalOcean você pagou?"));
        let params = c.params_de("escolher");
        assert_eq!(params["pergunta"], "busca:acao-1-p1");
        // Escolhe a segunda opção.
        let tela = c.tela_propostas();
        let escolhas: Vec<Value> = {
            fn colher(v: &Value, out: &mut Vec<Value>) {
                match v {
                    Value::Object(m) => {
                        if m.get("actionId").and_then(Value::as_str) == Some("escolher") {
                            out.push(m["params"].clone());
                        }
                        m.values().for_each(|x| colher(x, out));
                    }
                    Value::Array(a) => a.iter().for_each(|x| colher(x, out)),
                    _ => {}
                }
            }
            let mut v = Vec::new();
            colher(&tela, &mut v);
            v
        };
        assert_eq!(escolhas.len(), 2);
        let b_params = escolhas
            .iter()
            .find(|p| p["opcao"] != json!(a))
            .unwrap()
            .clone();
        let r = c.agir("es-1", "escolher", &b_params);
        assert_eq!(r, json!({"ok": true, "message": RECEBIDA}));
        // A resposta vira uma ordem que cita a pergunta; a Rita aplica só aquela.
        assert!(
            c.g.esperar(20_000, |_| c.ordem_guardada("escolha:es-1").estado
                == "respondida")
        );
        assert!(c.pagamentos(&a).is_empty());
        let b = b_params["opcao"].as_str().unwrap().to_owned();
        assert_eq!(c.pagamentos(&b).len(), 1);
        assert_eq!(c.pagamentos(&b)[0].valor, Centavos(9_000));
        assert_eq!(
            c.ordem_guardada("escolha:es-1").responde_a,
            Some(("busca:acao-1-p1".to_owned(), b))
        );
        // A pergunta respondida some; escolher outra opção agora é recusado.
        assert!(c.g.esperar(10_000, |e| {
            !e.telas["propostas"]
                .to_string()
                .contains("\"actionId\":\"escolher\"")
        }));
        let r = c.agir(
            "es-2",
            "escolher",
            &json!({"pergunta": "busca:acao-1-p1", "opcao": a}),
        );
        assert_eq!(r["ok"], false);
    }

    #[test]
    fn sem_provedor_a_ordem_falha_com_a_frase_e_a_tela_diz() {
        let c = cenario(Vec::new(), false, false);
        let r = c.ordem("acao-1", "Paguei a DigitalOcean");
        assert_eq!(r, json!({"ok": true, "message": RECEBIDA}));
        assert!(c.tela_tem("a Rita não está configurada"));
        assert!(c.tela_tem("sbf rita ordens chave"));
        let o = c.ordem_guardada("busca:acao-1");
        assert_eq!(o.estado, "falhou");
        assert_eq!(
            ler_resposta(o.resposta.as_deref().unwrap()).mensagem,
            SEM_PROVEDOR
        );
        assert_eq!(c.provedor.chamadas(), 0, "nada saiu");
        assert!(c.pagamentos(&id_dez(&c.rec)).is_empty());
    }

    #[test]
    fn nada_sensivel_sai_para_o_provedor_nem_para_as_telas() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_digitalocean(oc), false);
        c.ordem(
            "acao-1",
            "Paguei a DigitalOcean CPF 123.456.789-09 chave fulano@exemplo.com, coloca no centro LG",
        );
        assert!(c.tela_tem("Aprovar"));
        let mut enviado = String::new();
        for p in c.provedor.pedidos() {
            for m in p.mensagens {
                match m {
                    Mensagem::Sistema(t) | Mensagem::Usuario(t) => enviado.push_str(&t),
                    Mensagem::Assistente { texto, chamadas } => {
                        enviado.push_str(texto.as_deref().unwrap_or(""));
                        for ch in chamadas {
                            enviado.push_str(&ch.argumentos.to_string());
                        }
                    }
                    Mensagem::Ferramenta { conteudo, .. } => enviado.push_str(&conteudo),
                }
            }
        }
        assert!(enviado.contains("DigitalOcean"));
        assert!(!enviado.contains("123.456.789-09") && !enviado.contains("fulano@exemplo.com"));
        for tela in c.g.estado().telas.values() {
            let t = tela.to_string();
            assert!(!t.contains("123.456.789") && !t.contains("fulano@"), "{t}");
        }
        // Cada envio foi registrado antes (saida_ia, Parcial).
        let inv = rusqlite::Connection::open(c.cofre.join("inventario.sqlite")).unwrap();
        let (n, parcial): (i64, i64) = inv
            .query_row(
                "SELECT count(*), sum(nivel = 'parcial' AND destinatario = 'rita-celular') FROM saida_ia",
                [],
                |l| Ok((l.get(0)?, l.get(1)?)),
            )
            .unwrap();
        assert!(n >= 4, "{n}");
        assert_eq!(n, parcial);
    }

    #[test]
    fn a_nota_de_um_envio_vira_ordem_e_o_documento_chega_mascarado() {
        let c = cenario_com_roteiro(
            |_, _| {
                vec![
                    chamadas(&[("buscar_compromisso", json!({"nome": "DigitalOcean"}))]),
                    fim("li o comprovante"),
                ]
            },
            false,
        );
        let sha = "ab".repeat(32);
        {
            let inv = rusqlite::Connection::open(c.cofre.join("inventario.sqlite")).unwrap();
            inv.execute(
                "INSERT INTO caixa_entrada (content_hash, nome, canal, tipo, resumo, estado)
                 VALUES (?1, 'comprovante.png', 'celular', 'Comprovante Pix',
                         'Pix de R$ 150,00 para DigitalOcean E12345678202612011230abcdEFGH123', 'pronto')",
                [&sha],
            )
            .unwrap();
        }
        c.plano()
            .enfileirar_ordem_do_hub(
                "envio:s1",
                OrigemDaOrdem::Envio,
                "paguei a digitalocean",
                DIA,
                None,
                Some(&sha),
            )
            .unwrap();
        assert!(c.g.esperar(20_000, |_| c.ordem_guardada("envio:s1").estado
            == "respondida"));
        let enviado = format!(
            "{:?}",
            c.provedor
                .pedidos()
                .iter()
                .map(|p| format!("{:?}", p.mensagens))
                .collect::<Vec<_>>()
        );
        assert!(enviado.contains("Comprovante Pix"), "o tipo chega");
        assert!(
            !enviado.contains("E12345678202612011230abcdEFGH123"),
            "o ID do Pix não"
        );
        assert!(c.g.esperar(20_000, |e| {
            e.telas["propostas"]
                .to_string()
                .contains("li o comprovante")
        }));
    }

    #[test]
    fn a_nota_com_comprovante_lido_informa_o_valor_e_a_data_do_comprovante() {
        let c = cenario_com_roteiro(
            |oc, _| {
                vec![
                    chamadas(&[("buscar_compromisso", json!({"nome": "DigitalOcean"}))]),
                    chamadas(&[("informar_pagamento", json!({"ocorrencia": oc}))]),
                    fim("li o comprovante"),
                ]
            },
            false,
        );
        let oc = id_dez(&c.rec);
        let sha = "cd".repeat(32);
        entrada_na_caixa(&c.cofre, &sha, "pronto");
        proposta_do_comprovante(&c.cofre, &sha);
        c.plano()
            .enfileirar_ordem_do_hub(
                "envio:s2",
                OrigemDaOrdem::Envio,
                "paguei a digitalocean",
                DIA,
                None,
                Some(&sha),
            )
            .unwrap();
        assert!(c.g.esperar(20_000, |_| c.ordem_guardada("envio:s2").estado
            == "respondida"));
        let pagos = c.pagamentos(&oc);
        assert_eq!(pagos.len(), 1);
        assert_eq!(pagos[0].valor, Centavos(14_000), "o valor do comprovante");
        assert_eq!(pagos[0].data.to_string(), "2026-11-30");
    }

    #[test]
    fn a_nota_com_comprovante_protegido_nao_informa_pagamento() {
        let c = cenario_com_roteiro(
            |oc, _| {
                vec![
                    chamadas(&[("informar_pagamento", json!({"ocorrencia": oc}))]),
                    fim("pronto"),
                ]
            },
            false,
        );
        let oc = id_dez(&c.rec);
        let sha = "ef".repeat(32);
        entrada_na_caixa(&c.cofre, &sha, "protegido");
        c.plano()
            .enfileirar_ordem_do_hub(
                "envio:s3",
                OrigemDaOrdem::Envio,
                "paguei a digitalocean",
                DIA,
                None,
                Some(&sha),
            )
            .unwrap();
        assert!(c.g.esperar(20_000, |_| c.ordem_guardada("envio:s3").estado
            == "respondida"));
        assert!(c.pagamentos(&oc).is_empty());
        assert!(c.g.esperar(20_000, |e| {
            e.telas["propostas"]
                .to_string()
                .contains("o comprovante não foi lido")
        }));
    }

    // ---------------------------------------------------- texto livre em resposta (F2-CA-03)

    /// Deixa uma ordem respondida com uma pergunta aberta (`<ordem>-p1`, duas opções).
    fn pergunta_aberta_em(cofre: &Path, ordem: &str) -> String {
        let mut p = abrir_plano(cofre);
        p.enfileirar_ordem_do_hub(
            ordem,
            OrigemDaOrdem::Busca,
            "paguei a digitalocean",
            DIA,
            None,
            None,
        )
        .unwrap();
        let pergunta = format!("{ordem}-p1");
        p.marcar_ordem_do_hub(
            ordem,
            "respondida",
            &json!({
                "mensagem": "Qual?",
                "perguntas": [{
                    "id": pergunta,
                    "texto": "Qual DigitalOcean você pagou?",
                    "opcoes": [
                        {"id": "oc1", "rotulo": "vence 05/12, R$ 150,00"},
                        {"id": "oc2", "rotulo": "vence 12/12, R$ 90,00"},
                    ],
                }],
            })
            .to_string(),
        )
        .unwrap();
        pergunta
    }

    fn ordem_do_campo(texto: &str) -> sbf_hub::AcaoDeOrdem {
        sbf_hub::AcaoDeOrdem {
            acao_id: "livre-1".to_owned(),
            texto: texto.to_owned(),
            dia_do_envio: DIA,
            ocorrencia: None,
            ciclo: None,
        }
    }

    fn cofre_vazio() -> (tempfile::TempDir, PathBuf) {
        let raiz = tempfile::tempdir().expect("raiz");
        let cofre = raiz.path().join("cofre");
        std::fs::create_dir_all(&cofre).expect("cofre");
        drop(abrir_plano(&cofre));
        (raiz, cofre)
    }

    #[test]
    fn a_ordem_do_campo_com_uma_pergunta_aberta_recente_responde_a_ela() {
        use sbf_hub::RitaDoHub;
        let (_raiz, cofre) = cofre_vazio();
        let pergunta = pergunta_aberta_em(&cofre, "busca:q1");
        let mut plano = crate::hub::PlanoDoHubSqlite::novo(cofre.clone(), || DIA);
        plano
            .enfileirar_ordem(ordem_do_campo("a de 12/12"))
            .unwrap();
        let o = abrir_plano(&cofre)
            .ordem_do_hub("busca:livre-1")
            .unwrap()
            .unwrap();
        assert_eq!(o.responde_a, Some((pergunta.clone(), String::new())));
        // A pergunta não fica mais aberta na Tela.
        assert!(
            abrir_plano(&cofre)
                .pergunta_ja_respondida(&pergunta)
                .unwrap()
        );
        // E o processador monta a ordem com o texto e as opções da pergunta.
        let cadeia: FonteDaCadeia = Box::new(|| Err("sem chave".to_owned()));
        let proc = ProcessadorDoCofre::novo(cofre.clone(), cadeia, || DIA);
        let montada = proc.montar(&o);
        let q = montada.pergunta_aberta.expect("a pergunta aberta");
        assert_eq!(q.texto, "Qual DigitalOcean você pagou?");
        assert_eq!(q.opcoes.len(), 2);
        assert_eq!(montada.responde_a, None, "nenhuma opção foi tocada");
    }

    #[test]
    fn com_mais_de_uma_pergunta_aberta_ou_com_a_pergunta_velha_a_ordem_nao_liga() {
        use sbf_hub::RitaDoHub;
        // Duas abertas.
        let (_r1, cofre) = cofre_vazio();
        pergunta_aberta_em(&cofre, "busca:q1");
        pergunta_aberta_em(&cofre, "busca:q2");
        let mut plano = crate::hub::PlanoDoHubSqlite::novo(cofre.clone(), || DIA);
        plano
            .enfileirar_ordem(ordem_do_campo("a de 12/12"))
            .unwrap();
        let o = abrir_plano(&cofre)
            .ordem_do_hub("busca:livre-1")
            .unwrap()
            .unwrap();
        assert_eq!(o.responde_a, None);
        // Uma só, mas de duas horas atrás.
        let (_r2, cofre) = cofre_vazio();
        pergunta_aberta_em(&cofre, "busca:q1");
        rusqlite::Connection::open(cofre.join("planejamento.sqlite"))
            .unwrap()
            .execute(
                "UPDATE ordem_do_hub SET criada_em = '2020-01-01T00:00:00Z' WHERE id = 'busca:q1'",
                [],
            )
            .unwrap();
        let mut plano = crate::hub::PlanoDoHubSqlite::novo(cofre.clone(), || DIA);
        plano
            .enfileirar_ordem(ordem_do_campo("a de 12/12"))
            .unwrap();
        let o = abrir_plano(&cofre)
            .ordem_do_hub("busca:livre-1")
            .unwrap()
            .unwrap();
        assert_eq!(o.responde_a, None, "passou de 30 minutos");
    }

    /// Um cofre só com o inventário migrado (a caixa de entrada) e o catálogo de regras.
    fn cofre_de_documento() -> (tempfile::TempDir, PathBuf) {
        let raiz = tempfile::tempdir().expect("raiz");
        let cofre = raiz.path().join("cofre");
        std::fs::create_dir_all(&cofre).expect("cofre");
        let mut inv = Inventario::abrir(cofre.join("inventario.sqlite")).expect("abrir");
        inv.migrar(raiz.path().join("copia.sqlite"))
            .expect("migrar");
        (raiz, cofre)
    }

    fn entrada_na_caixa(cofre: &Path, sha: &str, estado: &str) {
        let inv = rusqlite::Connection::open(cofre.join("inventario.sqlite")).unwrap();
        inv.execute(
            "INSERT INTO caixa_entrada (content_hash, nome, canal, tipo, resumo, estado)
             VALUES (?1, 'comprovante.png', 'celular', 'Comprovante Pix', 'Pix de R$ 140,00', ?2)",
            [sha, estado],
        )
        .unwrap();
    }

    fn proposta_do_comprovante(cofre: &Path, sha: &str) {
        use sbf_regras::{Campo, DeOnde, Estado, Reconhecimento, Valor};
        let campo = |valor| Campo {
            valor,
            de_onde: DeOnde::Trecho { inicio: 0, fim: 1 },
        };
        let rec = Reconhecimento {
            regra: "comprovante-pix-banco-exemplo".to_owned(),
            versao: 1,
            checksum: "x".to_owned(),
            tipo_documental: "comprovante-pix-banco-exemplo".to_owned(),
            estado: Estado::Ativa,
            campos: [
                ("valor_centavos".to_owned(), campo(Valor::Centavos(14_000))),
                (
                    "data".to_owned(),
                    campo(Valor::Data("2026-11-30".to_owned())),
                ),
                (
                    "favorecido".to_owned(),
                    campo(Valor::Texto("Fulana de Tal".to_owned())),
                ),
                (
                    "id_transacao".to_owned(),
                    campo(Valor::Texto("E00000000202611301200ABCDEF123456".to_owned())),
                ),
            ]
            .into(),
            leitor: None,
            revisar: false,
            motivos: vec![],
            evidencias: vec![],
            exibir: vec![],
            propostas: vec![],
            identidade: None,
            repetido_de: None,
            chave: format!("chave-{sha}"),
        };
        let mut cat = Catalogo::abrir(&cofre.join(ARQUIVO_DAS_REGRAS)).unwrap();
        cat.registrar_proposta(&rec, sha).unwrap();
    }

    #[test]
    fn o_documento_da_ordem_traz_os_campos_do_comprovante_e_o_estado_da_caixa() {
        let (_raiz, cofre) = cofre_de_documento();
        let sha = "cd".repeat(32);
        entrada_na_caixa(&cofre, &sha, "pronto");
        proposta_do_comprovante(&cofre, &sha);
        let d = documento_da_ordem(&cofre, &sha);
        assert_eq!(
            d.campos.get("valor_centavos").map(String::as_str),
            Some("14000")
        );
        assert_eq!(d.campos.get("data").map(String::as_str), Some("2026-11-30"));
        assert_eq!(
            d.campos.get("favorecido").map(String::as_str),
            Some("Fulana de Tal")
        );
        assert_eq!(
            d.campos.get("id_transacao").map(String::as_str),
            Some("E00000000202611301200ABCDEF123456"),
            "o ID do Pix fica para a chave local; o motor não o manda ao provedor"
        );
        assert_eq!(d.campos.get("estado").map(String::as_str), Some("pronto"));
        assert_eq!(
            d.campos.get("tipo").map(String::as_str),
            Some("Comprovante Pix")
        );
    }

    #[test]
    fn documento_protegido_ou_sem_padrao_chega_sem_campos_e_com_o_estado() {
        let (_raiz, cofre) = cofre_de_documento();
        let sha = "ef".repeat(32);
        entrada_na_caixa(&cofre, &sha, "protegido");
        let d = documento_da_ordem(&cofre, &sha);
        assert_eq!(
            d.campos.get("estado").map(String::as_str),
            Some("protegido")
        );
        assert!(!d.campos.contains_key("valor_centavos"));
        // Sem a linha na caixa: só o hash.
        let sem_linha = documento_da_ordem(&cofre, &"00".repeat(32));
        assert!(sem_linha.campos.is_empty());
    }

    #[test]
    fn a_ordem_que_ficou_em_andamento_volta_para_a_fila_ao_subir() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_digitalocean(oc), false);
        // Para a ponte e deixa uma ordem "em andamento" (o worker caiu no meio).
        c.parar.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(800));
        let mut p = c.plano();
        p.enfileirar_ordem_do_hub("busca:x", OrigemDaOrdem::Busca, "paguei", DIA, None, None)
            .unwrap();
        p.marcar_ordem_do_hub("busca:x", "em_andamento", "{}")
            .unwrap();
        let provedor = Arc::clone(&c.provedor);
        let cadeia: FonteDaCadeia = Box::new(move || {
            Ok(CadeiaDeProvedores::nova(
                Arc::clone(&provedor) as Arc<dyn ProvedorDeConversa>,
                None,
            ))
        });
        let mut proc = ProcessadorDoCofre::novo(c.cofre.clone(), cadeia, || DIA);
        assert_eq!(proc.atender_proxima(), Atendimento::Atendida);
        assert_eq!(c.ordem_guardada("busca:x").estado, "respondida");
        assert_eq!(proc.atender_proxima(), Atendimento::SemOrdem);
        let _ = &c.ponte;
    }
    /// Deixa no cofre o que uma busca "para trás" deixaria: três conciliações exatas (propostas de
    /// centro fazem o papel delas) e um rascunho de padrão, numa ordem já respondida. Devolve os
    /// ids das propostas e os compromissos sobre os quais agem.
    fn semear_para_tras(c: &Cenario) -> (Vec<String>, Vec<String>) {
        use sbf_ia::NaturezaDoCusto;
        use sbf_rita::ordens::{CustoDaOrdem, PropostaDaOrdem};
        let mut p = c.plano();
        let mut propostas = Vec::new();
        let mut recs = Vec::new();
        for nome in ["Diarista A", "Diarista B", "Diarista C"] {
            let rec = criar(&mut p, nome, 20_000, 8, "Casa");
            let proposta = p
                .propor(
                    Alteracao::Excecao {
                        ocorrencia: IdOcorrencia::de_texto(&id_dez(&rec)).unwrap(),
                        excecao: sbf_planejamento::Excecao::CentroSoDesteMes {
                            centro: "LG".into(),
                        },
                    },
                    sbf_rita::ordens::sqlite::ORIGEM_DA_PROPOSTA,
                    &format!("rita:para-tras:{rec}"),
                )
                .unwrap();
            p.registrar_proposta_do_hub(&proposta.id, Some("busca:para-tras"), DIA)
                .unwrap();
            propostas.push(proposta.id);
            recs.push(rec);
        }
        let mut lista: Vec<PropostaDaOrdem> = propostas
            .iter()
            .map(|id| PropostaDaOrdem {
                proposta_id: id.clone(),
                descricao: "Conciliar o Pix de 05/12 com Diarista: R$ 200,00".to_owned(),
                sugeridos: Vec::new(),
                natureza: NaturezaDaProposta::Exata,
            })
            .collect();
        lista.push(PropostaDaOrdem {
            proposta_id: "rita-pix-do-favorecido-a1b2c3".to_owned(),
            descricao: "Rascunho de padrão criado; ative na janela.".to_owned(),
            sugeridos: Vec::new(),
            natureza: NaturezaDaProposta::RascunhoDePadrao,
        });
        let resposta = RespostaDaOrdem {
            mensagem: "Achei três Pix para trás".to_owned(),
            aplicadas: Vec::new(),
            propostas: lista,
            perguntas: Vec::new(),
            custo: CustoDaOrdem {
                tokens_entrada: 0,
                tokens_saida: 0,
                custo_dezmilesimos_usd: 0,
                natureza: NaturezaDoCusto::Zero,
                provedor: "falso".to_owned(),
                modelo: "falso-1".to_owned(),
                usou_reserva: false,
                chamadas_ao_modelo: 0,
                chamadas_de_ferramenta: 0,
            },
        };
        p.enfileirar_ordem_do_hub(
            "busca:para-tras",
            OrigemDaOrdem::Busca,
            "procura para trás os outros Pix da Diarista",
            DIA,
            None,
            None,
        )
        .unwrap();
        p.marcar_ordem_do_hub(
            "busca:para-tras",
            "respondida",
            &resposta_em_json(&resposta).to_string(),
        )
        .unwrap();
        (propostas, recs)
    }

    fn centro_de(c: &Cenario, rec: &str) -> Option<String> {
        c.plano().proximas(rec, comp(2026, 12), 1, DIA).unwrap()[0]
            .centro
            .clone()
    }

    #[test]
    fn as_exatas_do_para_tras_aparecem_juntas_e_aprovar_exatas_aprova_so_as_que_ainda_valem() {
        let c = cenario(vec![fim("ok")], true, false);
        let (propostas, recs) = semear_para_tras(&c);
        // A terceira ocorrência mudou depois de a proposta nascer.
        c.plano()
            .aplicar(
                Alteracao::InformarPagamento {
                    ocorrencia: IdOcorrencia::de_texto(&id_dez(&recs[2])).unwrap(),
                    valor: Centavos(1_000),
                    data: DIA,
                    prova: None,
                    ordem: None,
                    origem: OrigemDoPagamento::Manual,
                },
                Autor::Usuario,
            )
            .unwrap();
        // Uma ordem qualquer faz a ponte publicar as Telas com o que está no cofre.
        c.ordem("acao-1", "oi");
        assert!(c.tela_tem("Aprovar as 2 exatas"), "{}", c.tela_propostas());
        let tela = c.tela_propostas().to_string();
        assert!(tela.contains("Rascunho de padrão criado; ative na janela"));
        assert!(
            !tela.contains("rita-pix-do-favorecido"),
            "o id do padrão não vai ao celular"
        );
        assert!(tela.contains("precisa revisar"), "a terceira mudou: {tela}");
        // O botão das exatas leva o id da ordem de origem, nunca ids de proposta.
        let params = c.params_de("aprovar-exatas");
        assert_eq!(params, json!({"ordem": "busca:para-tras"}));

        let r = c.agir("lt-1", "aprovar-exatas", &params);
        assert_eq!(r["ok"], true, "{r}");
        assert!(
            r["message"].as_str().unwrap().contains("2 aprovadas"),
            "{r}"
        );
        assert_eq!(centro_de(&c, &recs[0]).as_deref(), Some("LG"));
        assert_eq!(centro_de(&c, &recs[1]).as_deref(), Some("LG"));
        assert_eq!(
            centro_de(&c, &recs[2]).as_deref(),
            Some("Casa"),
            "a desatualizada não foi aplicada"
        );
        let plano = c.plano();
        let pendentes = plano.propostas(true).unwrap();
        assert_eq!(pendentes.len(), 1);
        assert_eq!(pendentes[0].id, propostas[2]);
        let historico = plano.historico(None, 100).unwrap();
        assert!(historico.iter().filter(|e| e.autor == Autor::Hub).count() >= 2);
        let antes = historico.len();
        // O mesmo id outra vez: um efeito só.
        let mesma = c.g.estado().entregues["lt-1"].clone();
        c.g.estado().pendentes.push_back(mesma);
        assert!(c.g.esperar(5000, |e| e.pendentes.is_empty()));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(c.plano().historico(None, 100).unwrap().len(), antes);
        // Outro id para o mesmo conjunto: sobrou só a desatualizada, que segue recusada.
        let r = c.agir(
            "lt-2",
            "aprovar-exatas",
            &json!({"ordem": "busca:para-tras"}),
        );
        assert_eq!(r["ok"], false, "{r}");
        // Um conjunto que não existe, ou o id de uma proposta no lugar da ordem, não aprova nada.
        let r = c.agir(
            "lt-3",
            "aprovar-exatas",
            &json!({"ordem": "busca:nao-existe"}),
        );
        assert_eq!(r["ok"], false, "{r}");
        let r = c.agir("lt-4", "aprovar-exatas", &json!({"ordem": propostas[2]}));
        assert_eq!(r["ok"], false, "{r}");
        assert_eq!(c.plano().propostas(true).unwrap().len(), 1);
    }

    #[test]
    fn rascunho_de_padrao_nunca_tem_botao_de_aprovar_no_celular() {
        let c = cenario(vec![fim("ok")], true, false);
        let (_, _) = semear_para_tras(&c);
        c.ordem("acao-1", "oi");
        assert!(c.tela_tem("Rascunho de padrão criado; ative na janela"));
        // O id do rascunho não é uma proposta do planejamento: nenhum botão leva a ele.
        let tela = c.tela_propostas();
        let mut acoes = Vec::new();
        fn colher(v: &Value, out: &mut Vec<Value>) {
            match v {
                Value::Object(m) => {
                    if m.get("type").and_then(Value::as_str) == Some("action") {
                        out.push(v.clone());
                    }
                    m.values().for_each(|x| colher(x, out));
                }
                Value::Array(a) => a.iter().for_each(|x| colher(x, out)),
                _ => {}
            }
        }
        colher(&tela, &mut acoes);
        assert!(!acoes.is_empty());
        assert!(
            acoes
                .iter()
                .all(|a| !a.to_string().contains("rita-pix-do-favorecido")),
            "{acoes:?}"
        );
    }

    #[test]
    fn a_primeira_ordem_faz_backup_do_planejamento_e_das_regras_antes_de_escrever() {
        let c = cenario(vec![fim("ok")], true, false);
        // As regras já existem (o cofre real as tem): o backup precisa copiá-las também.
        drop(Catalogo::abrir(&c.cofre.join(ARQUIVO_DAS_REGRAS)).unwrap());
        c.ordem("acao-1", "oi");
        // Espera a Rita responder: o backup vem antes de a ordem sair de `nova`.
        assert!(c.tela_tem("Respondida"), "{}", c.tela_propostas());
        let pasta = c.cofre.join("backups").join("mcp");
        let nomes: Vec<String> = std::fs::read_dir(&pasta)
            .expect("pasta de backups")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            nomes.iter().any(|n| n.starts_with("planejamento-")),
            "{nomes:?}"
        );
        assert!(nomes.iter().any(|n| n.starts_with("regras-")), "{nomes:?}");
    }

    // ------------------------------------------------------------------ pausa e retomada

    const ORDEM_DE_PAUSA: &str =
        "tira a DigitalOcean de dezembro para frente, porque agora quem paga é ela";

    fn roteiro_da_pausa(oc: &str) -> Vec<Passo> {
        let _ = oc;
        vec![
            chamadas(&[("buscar_compromisso", json!({"nome": "DigitalOcean"}))]),
            chamadas(&[(
                "propor_pausa",
                json!({
                    "compromisso": "DigitalOcean", "desde": "2026-12",
                    "motivo": "agora quem paga é ela"
                }),
            )]),
            fim("pronto"),
        ]
    }

    impl Cenario {
        /// Espera o card `tela` conter (ou deixar de conter) o trecho.
        fn card_tem(&self, tela: &str, trecho: &str, deve: bool) -> bool {
            let (tela, trecho) = (tela.to_owned(), trecho.to_owned());
            self.g.esperar(20_000, move |e| {
                e.telas
                    .get(&tela)
                    .is_some_and(|t| t.to_string().contains(&trecho) == deve)
            })
        }

        fn pausas_da_digitalocean(&self) -> Vec<sbf_planejamento::Pausa> {
            self.plano().recorrente(&self.rec).unwrap().unwrap().pausas
        }
    }

    #[test]
    fn a_ordem_de_tirar_vira_proposta_de_pausa_aceitar_pausa_e_o_card_ganha_a_secao_pausadas() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_pausa(oc), false);
        let r = c.ordem("acao-1", ORDEM_DE_PAUSA);
        assert_eq!(r, json!({"ok": true, "message": RECEBIDA}));

        // A Rita só propôs: o texto do celular diz a pausa, o motivo e que fica o previsto.
        assert!(c.tela_tem("Aprovar"), "{}", c.tela_propostas());
        let tela = c.tela_propostas().to_string();
        assert!(
            tela.contains(
                "Pausar DigitalOcean a partir de 12/2026 — agora quem paga é ela. Fica o previsto, a pagar R$ 0."
            ),
            "{tela}"
        );
        assert!(c.pausas_da_digitalocean().is_empty(), "propor não pausa");
        assert!(
            c.plano()
                .historico(None, 50)
                .unwrap()
                .iter()
                .all(|e| e.autor != Autor::Hub)
        );
        let card = c.g.tela("ciclo-2026-11").unwrap().to_string();
        assert!(!card.contains("\"id\":\"pausadas\""));
        assert!(card.contains("DigitalOcean"), "ainda é saída: {card}");

        // Aceitar: aplica a pausa com autor hub, a ocorrência sai do Falta pagar e vai para as
        // Pausadas, recolhida, com o previsto.
        let params = c.params_de("aprovar");
        let r = c.agir("ap-1", "aprovar", &params);
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(c.pausas_da_digitalocean().len(), 1);
        assert!(
            c.plano()
                .historico(None, 50)
                .unwrap()
                .iter()
                .any(|e| e.autor == Autor::Hub)
        );
        assert!(
            c.card_tem("ciclo-2026-11", "\"id\":\"pausadas\"", true),
            "o card devia ganhar a seção Pausadas: {}",
            c.g.tela("ciclo-2026-11").unwrap()
        );
        let card = c.g.tela("ciclo-2026-11").unwrap();
        let cs = card["components"].as_array().unwrap();
        let secao = cs.iter().find(|x| x["id"] == "pausadas").unwrap();
        assert_eq!(secao["collapsed"], true);
        assert_eq!(secao["summary"], "1 pausada · R$ 150,00 previsto");
        assert_eq!(cs[cs.len() - 2]["id"], "pausadas", "no fim do card");
        let item = &secao["children"][0]["items"][0];
        assert_eq!(item["title"], "DigitalOcean");
        assert!(item["subtitle"].as_str().unwrap().contains("a pagar R$ 0"));
        // Fora do Falta pagar: nenhum grupo em aberto leva a DigitalOcean.
        assert!(
            cs.iter()
                .filter(|x| x["type"] == "section" && x["id"] != "pausadas")
                .all(|x| !x.to_string().contains("DigitalOcean")),
            "saiu do Falta pagar"
        );

        // O mesmo toque de novo é um efeito só; outro toque na mesma proposta já está decidido.
        let antes = c.plano().historico(None, 50).unwrap().len();
        let mesma = c.g.estado().entregues["ap-1"].clone();
        c.g.estado().pendentes.push_back(mesma);
        assert!(c.g.esperar(5000, |e| e.pendentes.is_empty()));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(c.plano().historico(None, 50).unwrap().len(), antes);
        let r = c.agir("ap-2", "aprovar", &params);
        assert_eq!(r["ok"], false);
        assert_eq!(c.pausas_da_digitalocean().len(), 1, "uma pausa só");
    }

    #[test]
    fn recusar_a_proposta_de_pausa_nao_grava_nada() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_pausa(oc), false);
        c.ordem("acao-1", ORDEM_DE_PAUSA);
        assert!(c.tela_tem("Aprovar"));
        let r = c.agir("ds-1", "descartar", &c.params_de("descartar"));
        assert_eq!(r["ok"], true, "{r}");
        assert!(c.pausas_da_digitalocean().is_empty());
        assert_eq!(
            c.plano().propostas(false).unwrap()[0].estado,
            EstadoDaProposta::Recusada
        );
        let card = c.g.tela("ciclo-2026-11").unwrap().to_string();
        assert!(!card.contains("\"id\":\"pausadas\""));
    }

    #[test]
    fn compromisso_que_mudou_antes_de_aceitar_recusa_com_mensagem_curta_e_nao_pausa() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_pausa(oc), false);
        c.ordem("acao-1", ORDEM_DE_PAUSA);
        assert!(c.tela_tem("Aprovar"));
        let params = c.params_de("aprovar");
        // O usuário renomeia o compromisso no computador: a versão de base já é outra.
        let mut plano = c.plano();
        let base = plano
            .recorrente(&c.rec)
            .unwrap()
            .unwrap()
            .versao_do_registro;
        plano
            .aplicar(
                Alteracao::Renomear {
                    recorrente: c.rec.clone(),
                    nome: "DigitalOcean (nuvem)".into(),
                    versao_base: base,
                },
                Autor::Usuario,
            )
            .unwrap();
        drop(plano);
        let r = c.agir("ap-1", "aprovar", &params);
        assert_eq!(
            r,
            json!({"ok": false, "message": "O compromisso mudou; a proposta precisa de nova revisão"})
        );
        assert!(c.pausas_da_digitalocean().is_empty());
        assert_eq!(
            c.plano().propostas(true).unwrap().len(),
            1,
            "segue pendente"
        );
    }

    #[test]
    fn a_ordem_de_voltar_vira_proposta_de_retomada_e_aceitar_devolve_o_mes_ao_falta_pagar() {
        let c = cenario_com_roteiro(|oc, _| roteiro_da_pausa(oc), false);
        c.ordem("acao-1", ORDEM_DE_PAUSA);
        assert!(c.tela_tem("Aprovar"));
        let r = c.agir("ap-1", "aprovar", &c.params_de("aprovar"));
        assert_eq!(r["ok"], true, "{r}");
        // Janeiro (card 2026-12) também está pausado, na seção Pausadas.
        assert!(c.card_tem("ciclo-2026-12", "\"id\":\"pausadas\"", true));

        c.provedor.empilhar(chamadas(&[(
            "buscar_compromisso",
            json!({"nome": "DigitalOcean"}),
        )]));
        c.provedor.empilhar(chamadas(&[(
            "propor_retomada",
            json!({"compromisso": "DigitalOcean", "desde": "2027-01"}),
        )]));
        c.provedor.empilhar(fim("pronto"));
        c.ordem("acao-2", "volta a DigitalOcean a partir de janeiro");
        assert!(
            c.tela_tem("Retomar DigitalOcean a partir de 01/2027"),
            "{}",
            c.tela_propostas()
        );
        assert_eq!(c.pausas_da_digitalocean()[0].ate, None, "propor não retoma");
        let r = c.agir("ap-3", "aprovar", &c.params_de("aprovar"));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(c.pausas_da_digitalocean()[0].ate, Some(comp(2027, 1)));
        // Janeiro volta a gerar o que pagar; dezembro segue pausado.
        assert!(
            c.card_tem("ciclo-2026-12", "\"id\":\"pausadas\"", false),
            "{}",
            c.g.tela("ciclo-2026-12").unwrap()
        );
        assert!(
            c.g.tela("ciclo-2026-12")
                .unwrap()
                .to_string()
                .contains("DigitalOcean")
        );
        assert!(
            c.g.tela("ciclo-2026-11")
                .unwrap()
                .to_string()
                .contains("\"id\":\"pausadas\"")
        );
    }

    #[test]
    fn o_motivo_com_cpf_ou_chave_pix_nao_chega_ao_provedor_nem_ao_celular() {
        let c = cenario_com_roteiro(
            |_, _| {
                vec![
                    chamadas(&[(
                        "propor_pausa",
                        json!({
                            "compromisso": "DigitalOcean", "desde": "2026-12",
                            "motivo": "paga ela, CPF 123.456.789-09, pix 12345678901"
                        }),
                    )]),
                    fim("pronto"),
                ]
            },
            false,
        );
        c.ordem(
            "acao-1",
            "tira a DigitalOcean, paga o CPF 123.456.789-09 pela chave 12345678901",
        );
        assert!(c.tela_tem("Aprovar"));
        let r = c.agir("ap-1", "aprovar", &c.params_de("aprovar"));
        assert_eq!(r["ok"], true, "{r}");
        assert!(c.card_tem("ciclo-2026-11", "\"id\":\"pausadas\"", true));
        for tela in c.g.estado().telas.values() {
            let t = tela.to_string();
            assert!(
                !t.contains("123.456.789") && !t.contains("12345678901"),
                "{t}"
            );
        }
        for p in c.provedor.pedidos() {
            for m in p.mensagens {
                let t = match m {
                    Mensagem::Sistema(t) | Mensagem::Usuario(t) => t,
                    Mensagem::Assistente { texto, chamadas } => {
                        texto.unwrap_or_default()
                            + &chamadas
                                .iter()
                                .map(|c| c.argumentos.to_string())
                                .collect::<String>()
                    }
                    Mensagem::Ferramenta { conteudo, .. } => conteudo,
                };
                assert!(
                    !t.contains("123.456.789") && !t.contains("12345678901"),
                    "{t}"
                );
            }
        }
    }

    // ------------------------------------------------------------------ pausar e retomar pelo detalhe

    /// O `screenId` do detalhe e a revisão de uma ocorrência do ciclo `ciclo`, lidos do plano real.
    fn detalhe_e_revisao(c: &Cenario, ciclo: &str, oc: &str) -> (String, String) {
        use sbf_hub::PlanoDoHub as _;
        let plano = crate::hub::PlanoDoHubSqlite::novo(c.cofre.clone(), || DIA);
        let ciclo = sbf_livro::Ciclo::do_nome(ciclo, sbf_livro::DiaDeCorte::PADRAO).unwrap();
        let v = plano.visao_do_ciclo(ciclo, DIA).unwrap();
        let l = v
            .com_detalhe()
            .find(|l| l.id == oc)
            .unwrap_or_else(|| panic!("sem {oc} no ciclo"))
            .clone();
        (sbf_hub::telas::id_da_tela_da_linha(&l), l.revisao)
    }

    fn tela_de(c: &Cenario, id: &str) -> String {
        c.g.tela(id).map(|t| t.to_string()).unwrap_or_default()
    }

    #[test]
    fn pausar_daqui_para_frente_pelo_detalhe_aplica_no_plano_real_uma_vez_e_retomar_volta_um_mes() {
        let c = cenario(Vec::new(), true, false);
        let dez = id_dez(&c.rec);
        let (tela_dez, rev) = detalhe_e_revisao(&c, "2026-11", &dez);
        assert!(c.g.esperar(5000, |e| e.telas.contains_key(&tela_dez)));
        assert!(tela_de(&c, &tela_dez).contains("\"actionId\":\"pausar\""));

        // Revisão velha: recusa curta, nada gravado.
        c.g.enfileirar(
            "p-velha",
            &tela_dez,
            "pausar",
            &json!({"ocorrencia": dez, "revisao": "velha", "motivo": "x"}),
        );
        let r = c.resultado("p-velha");
        assert_eq!(
            r,
            json!({"ok": false, "message": "A ocorrência mudou; confira e envie de novo"})
        );
        assert!(c.pausas_da_digitalocean().is_empty());

        c.g.enfileirar(
            "p-1",
            &tela_dez,
            "pausar",
            &json!({"ocorrencia": dez, "revisao": rev, "motivo": "agora quem paga é ela"}),
        );
        assert_eq!(
            c.resultado("p-1"),
            json!({"ok": true, "message": "Pausado a partir de 12/2026."})
        );
        let pausas = c.pausas_da_digitalocean();
        assert_eq!(pausas.len(), 1);
        assert_eq!((pausas[0].desde, pausas[0].ate), (comp(2026, 12), None));
        let historico = c.plano().historico(Some(&c.rec), 10).unwrap();
        assert!(historico.iter().any(|e| e.autor == Autor::Hub));
        // Os cards publicados daqui para frente foram republicados (dezembro e janeiro).
        assert!(c.card_tem("ciclo-2026-11", "\"id\":\"pausadas\"", true));
        assert!(c.card_tem("ciclo-2026-12", "\"id\":\"pausadas\"", true));
        assert!(c.card_tem(
            &tela_dez,
            "Pausada desde 12/2026 — agora quem paga é ela",
            true
        ));

        // O mesmo toque de novo: um efeito só.
        let antes = c.plano().historico(None, 100).unwrap().len();
        let mesma = c.g.estado().entregues["p-1"].clone();
        c.g.estado().pendentes.push_back(mesma);
        assert!(c.g.esperar(5000, |e| e.pendentes.is_empty()));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(c.plano().historico(None, 100).unwrap().len(), antes);

        // No mês em que a pausa começa não há retomada (o plano recusa; o botão nem aparece).
        assert!(!tela_de(&c, &tela_dez).contains("\"actionId\":\"retomar\""));
        let (_, rev_dez) = detalhe_e_revisao(&c, "2026-11", &dez);
        c.g.enfileirar(
            "r-0",
            &tela_dez,
            "retomar",
            &json!({"ocorrencia": dez, "revisao": rev_dez}),
        );
        let r0 = c.resultado("r-0");
        assert_eq!(r0["ok"], false);
        assert_eq!(
            r0["message"],
            "A pausa começa neste mês: use Desfazer a pausa."
        );
        assert_eq!(c.pausas_da_digitalocean()[0].ate, None);
        // No mês em que a pausa começa o botão é Desfazer a pausa.
        assert!(tela_de(&c, &tela_dez).contains("\"actionId\":\"desfazer-pausa\""));

        // Retomar a partir de janeiro: abre o detalhe de janeiro (sob demanda) e toca em Retomar.
        let jan = format!("{}:2027-01", c.rec);
        let (tela_jan, rev_jan) = detalhe_e_revisao(&c, "2026-12", &jan);
        c.g.enfileirar(
            "abrir-jan",
            "ciclo-2026-12",
            "abrir-tela",
            &json!({"screenId": tela_jan}),
        );
        assert_eq!(c.resultado("abrir-jan")["ok"], true);
        assert!(tela_de(&c, &tela_jan).contains("\"actionId\":\"retomar\""));
        c.g.enfileirar(
            "r-1",
            &tela_jan,
            "retomar",
            &json!({"ocorrencia": jan, "revisao": rev_jan}),
        );
        assert_eq!(
            c.resultado("r-1"),
            json!({"ok": true, "message": "Retomado a partir de 01/2027."})
        );
        assert_eq!(c.pausas_da_digitalocean()[0].ate, Some(comp(2027, 1)));
        assert!(c.card_tem("ciclo-2026-12", "\"id\":\"pausadas\"", false));
        assert!(
            tela_de(&c, "ciclo-2026-11").contains("\"id\":\"pausadas\""),
            "dezembro segue pausado"
        );
    }

    #[test]
    fn desfazer_a_pausa_pelo_detalhe_remove_a_pausa_inteira_no_plano_real_e_sai_das_pausadas() {
        let c = cenario(Vec::new(), true, false);
        let dez = id_dez(&c.rec);
        let (tela_dez, rev) = detalhe_e_revisao(&c, "2026-11", &dez);
        assert!(c.g.esperar(5000, |e| e.telas.contains_key(&tela_dez)));
        c.g.enfileirar(
            "p-1",
            &tela_dez,
            "pausar",
            &json!({"ocorrencia": dez, "revisao": rev, "motivo": "por engano"}),
        );
        assert_eq!(c.resultado("p-1")["ok"], true);
        assert!(c.card_tem("ciclo-2026-11", "\"id\":\"pausadas\"", true));
        let (_, rev2) = detalhe_e_revisao(&c, "2026-11", &dez);
        c.g.enfileirar(
            "d-1",
            &tela_dez,
            "desfazer-pausa",
            &json!({"ocorrencia": dez, "revisao": rev2}),
        );
        assert_eq!(
            c.resultado("d-1"),
            json!({"ok": true, "message": "Pausa de 12/2026 desfeita."})
        );
        assert!(c.card_tem("ciclo-2026-11", "\"id\":\"pausadas\"", false));
        assert!(c.card_tem("ciclo-2026-12", "\"id\":\"pausadas\"", false));
        // A pausa vazia fica no histórico (com Desfazer na janela) e já não suprime nada.
        let historico = c.plano().historico(Some(&c.rec), 10).unwrap();
        assert!(historico.iter().filter(|e| e.autor == Autor::Hub).count() >= 2);
        // Outra pausa no mesmo lugar volta a valer.
        let (_, rev3) = detalhe_e_revisao(&c, "2026-11", &dez);
        c.g.enfileirar(
            "p-2",
            &tela_dez,
            "pausar",
            &json!({"ocorrencia": dez, "revisao": rev3, "motivo": "de novo"}),
        );
        assert_eq!(c.resultado("p-2")["ok"], true);
    }
}
