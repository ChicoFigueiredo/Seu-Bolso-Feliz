//! O banco do planejamento: `planejamento.sqlite` (ADR-019).
//!
//! - Migrações por `PRAGMA user_version`, WAL e `foreign_keys`.
//! - **Só cresce**: o histórico não aceita `UPDATE` nem `DELETE` (gatilhos), e recorrentes,
//!   versões, pausas e exceções não aceitam `DELETE`. A exclusão é lógica.
//! - As ocorrências nunca são gravadas; o banco guarda só as regras e as decisões.
//! - Nenhum valor ou nome vai a log: os erros aqui carregam só a mensagem do SQLite.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::{
    AlvoDoDocumento, Assinatura, Autor, Cancelamento, Centavos, Competencia, Composicao,
    Conciliacao, Data, DocumentoVinculado, ErroDoPlanejamento, EstadoDoVigia, Excecao,
    ExcecaoGravada, Exclusao, Grupo, IdOcorrencia, ItemParaResolver, OrigemDoPagamento,
    PagamentoInformado, Pausa, Procura, Quem, Recorrente, Resultado, Versao, Vigia,
    VigiasDoCompromisso,
};

/// A versão do esquema que este código cria e entende.
pub const VERSAO_DO_ESQUEMA: u32 = 14;

const ESPERA_OCUPADO: Duration = Duration::from_secs(30);

/// A escada de migrações: o item `i` leva o banco de `i` a `i + 1`.
const MIGRACOES: &[&str] = &[
    // 1: o esquema inicial.
    "
    CREATE TABLE grupos (
        nome    TEXT PRIMARY KEY,
        posicao INTEGER NOT NULL
    );

    CREATE TABLE recorrentes (
        id                 TEXT PRIMARY KEY,
        nome               TEXT NOT NULL,
        grupo              TEXT NOT NULL,
        subgrupo           TEXT,
        posicao            INTEGER NOT NULL,
        natureza           TEXT NOT NULL,
        prazo              TEXT NOT NULL,
        arquivado          INTEGER NOT NULL DEFAULT 0,
        excluido           TEXT,
        versao_do_registro INTEGER NOT NULL,
        criado_em          TEXT NOT NULL
    );

    CREATE TABLE versoes (
        id            TEXT PRIMARY KEY,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        desde         TEXT NOT NULL,
        valor         INTEGER,
        certeza       TEXT NOT NULL,
        fonte         TEXT NOT NULL,
        frequencia    TEXT NOT NULL,
        conta         TEXT,
        centro        TEXT,
        fornecedor    TEXT,
        categoria     TEXT,
        nota          TEXT,
        UNIQUE (recorrente_id, desde)
    );

    CREATE TABLE pausas (
        id            TEXT PRIMARY KEY,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        desde         TEXT NOT NULL,
        ate           TEXT,
        motivo        TEXT NOT NULL
    );

    CREATE TABLE cancelamentos (
        recorrente_id TEXT PRIMARY KEY REFERENCES recorrentes(id),
        desde         TEXT NOT NULL,
        motivo        TEXT NOT NULL,
        comprovado    INTEGER NOT NULL
    );

    CREATE TABLE excecoes (
        id            TEXT PRIMARY KEY,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        ocorrencia    TEXT NOT NULL,
        competencia   TEXT NOT NULL,
        parcela       INTEGER,
        tipo          TEXT NOT NULL,
        excecao       TEXT NOT NULL,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        desfeita      INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX excecoes_por_recorrente ON excecoes (recorrente_id);

    CREATE TABLE conciliacoes (
        ocorrencia    TEXT NOT NULL,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        competencia   TEXT NOT NULL,
        parcela       INTEGER,
        movimento     TEXT NOT NULL,
        valor         INTEGER NOT NULL,
        data          TEXT NOT NULL,
        confirmada    INTEGER NOT NULL,
        PRIMARY KEY (ocorrencia, movimento)
    );
    CREATE INDEX conciliacoes_por_recorrente ON conciliacoes (recorrente_id);

    CREATE TABLE propostas (
        id        TEXT PRIMARY KEY,
        alteracao TEXT NOT NULL,
        origem    TEXT NOT NULL,
        chave     TEXT NOT NULL UNIQUE,
        criada_em TEXT NOT NULL,
        expira_em TEXT NOT NULL,
        estado    TEXT NOT NULL,
        motivo    TEXT
    );

    CREATE TABLE origens_importadas (
        sha256        TEXT NOT NULL,
        aba           TEXT NOT NULL,
        linha         INTEGER NOT NULL,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        UNIQUE (sha256, aba, linha)
    );

    CREATE TABLE historico (
        sequencia     INTEGER PRIMARY KEY AUTOINCREMENT,
        id            TEXT NOT NULL UNIQUE,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        alvo          TEXT NOT NULL,
        recorrente_id TEXT,
        resumo        TEXT NOT NULL,
        alteracao     TEXT NOT NULL
    );
    CREATE INDEX historico_por_recorrente ON historico (recorrente_id);

    -- O histórico só cresce; o que é regra ou decisão nunca é apagado de fato.
    CREATE TRIGGER historico_sem_update BEFORE UPDATE ON historico
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER historico_sem_delete BEFORE DELETE ON historico
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER recorrentes_sem_delete BEFORE DELETE ON recorrentes
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER versoes_sem_delete BEFORE DELETE ON versoes
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER pausas_sem_delete BEFORE DELETE ON pausas
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER excecoes_sem_delete BEFORE DELETE ON excecoes
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
    // 2: configuração (início do acompanhamento).
    "
    CREATE TABLE configuracao (
        chave TEXT PRIMARY KEY,
        valor TEXT NOT NULL
    );
    ",
    // 3: o início do acompanhamento passa de competência (AAAA-MM) para data (AAAA-MM-DD);
    // o valor antigo vira o dia 1 do mês.
    "
    UPDATE configuracao SET valor = valor || '-01'
    WHERE chave = 'inicio_do_acompanhamento' AND length(valor) = 7;
    ",
    // 4: composição do salário (rubricas) e documentos vinculados. Sem DELETE: a composição
    // de mesmo `desde` é substituída no lugar e o documento é desvinculado por marca.
    "
    CREATE TABLE composicoes (
        id            TEXT PRIMARY KEY,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        desde         TEXT NOT NULL,
        rubricas      TEXT NOT NULL,
        documento     TEXT,
        origem        TEXT NOT NULL,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        UNIQUE (recorrente_id, desde)
    );

    CREATE TABLE documentos_vinculados (
        id            TEXT PRIMARY KEY,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        ocorrencia    TEXT,
        sha256        TEXT NOT NULL,
        tipo          TEXT NOT NULL,
        nome          TEXT NOT NULL,
        data          TEXT,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        desvinculado  INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX documentos_por_recorrente ON documentos_vinculados (recorrente_id);

    CREATE TRIGGER composicoes_sem_delete BEFORE DELETE ON composicoes
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER documentos_vinculados_sem_delete BEFORE DELETE ON documentos_vinculados
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
    // 5: contas (apelido do planejamento -> conta do extrato) e assinaturas dos recorrentes.
    // Sem DELETE: desfazer um par ou tirar uma assinatura deixa a linha com o campo vazio, e o
    // que mudou fica no histórico.
    "
    CREATE TABLE contas_do_planejamento (
        apelido          TEXT PRIMARY KEY,
        conta_do_extrato TEXT,
        quando           TEXT NOT NULL,
        autor            TEXT NOT NULL
    );

    CREATE TABLE assinaturas (
        recorrente_id TEXT PRIMARY KEY REFERENCES recorrentes(id),
        texto         TEXT,
        janela_dias   INTEGER,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL
    );

    CREATE TRIGGER contas_do_planejamento_sem_delete BEFORE DELETE ON contas_do_planejamento
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER assinaturas_sem_delete BEFORE DELETE ON assinaturas
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
    // 6: desconciliar é exclusão lógica (`desfeita`), e a conciliação lembra quem a gravou
    // (`autor`, em JSON): a automática das três provas aparece como tal e, desfeita, não é
    // refeita sozinha (`sem_automatico` fica marcado para sempre no par). Sem DELETE.
    "
    ALTER TABLE conciliacoes ADD COLUMN desfeita INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE conciliacoes ADD COLUMN autor TEXT;
    ALTER TABLE conciliacoes ADD COLUMN sem_automatico INTEGER NOT NULL DEFAULT 0;
    ",
    // 7: Desfazer (D15). `inversas` guarda, por linha do histórico, a alteração que a desfaz;
    // `desfeitos` liga a linha desfeita à linha do Desfazer. Desfazer um cancelamento deixa a
    // linha marcada (`desfeito`), sem DELETE. Tudo só cresce.
    "
    ALTER TABLE cancelamentos ADD COLUMN desfeito INTEGER NOT NULL DEFAULT 0;

    CREATE TABLE inversas (
        historico_id TEXT PRIMARY KEY,
        inversa      TEXT NOT NULL
    );

    CREATE TABLE desfeitos (
        original_id  TEXT PRIMARY KEY,
        desfazedor_id TEXT NOT NULL UNIQUE,
        quando       TEXT NOT NULL
    );

    CREATE TRIGGER inversas_sem_update BEFORE UPDATE ON inversas
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER inversas_sem_delete BEFORE DELETE ON inversas
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER desfeitos_sem_update BEFORE UPDATE ON desfeitos
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER desfeitos_sem_delete BEFORE DELETE ON desfeitos
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    ",
    // 8: Modelo de compromisso e Cálculo. `calculos` guarda as versões imutáveis do script
    // (só `desfeita` muda, ao desfazer a criação); `ligacoes_de_modelo` liga um compromisso a
    // um modelo, preso a uma versão do Cálculo; `valores_de_parametro` guarda cada valor com
    // vigência (`desde`). Sem DELETE: desfazer deixa a linha marcada.
    "
    CREATE TABLE modelos (
        id         TEXT PRIMARY KEY,
        nome       TEXT NOT NULL,
        parametros TEXT NOT NULL,
        quando     TEXT NOT NULL,
        autor      TEXT NOT NULL,
        desfeito   INTEGER NOT NULL DEFAULT 0,
        fabrica    INTEGER NOT NULL DEFAULT 0
    );
    CREATE UNIQUE INDEX modelos_nome_vivo ON modelos (nome) WHERE desfeito = 0;

    CREATE TABLE calculos (
        id        TEXT PRIMARY KEY,
        modelo_id TEXT NOT NULL REFERENCES modelos(id),
        versao    INTEGER NOT NULL,
        fonte     TEXT NOT NULL,
        checksum  TEXT NOT NULL,
        quando    TEXT NOT NULL,
        autor     TEXT NOT NULL,
        desfeita  INTEGER NOT NULL DEFAULT 0,
        UNIQUE (modelo_id, versao)
    );

    CREATE TABLE ligacoes_de_modelo (
        recorrente_id TEXT PRIMARY KEY REFERENCES recorrentes(id),
        modelo_id     TEXT NOT NULL REFERENCES modelos(id),
        calculo_id    TEXT NOT NULL REFERENCES calculos(id),
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        desligada     INTEGER NOT NULL DEFAULT 0
    );

    CREATE TABLE valores_de_parametro (
        id            TEXT PRIMARY KEY,
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        parametro     TEXT NOT NULL,
        desde         TEXT NOT NULL,
        valor         TEXT NOT NULL,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        desfeito      INTEGER NOT NULL DEFAULT 0,
        UNIQUE (recorrente_id, parametro, desde)
    );

    CREATE TRIGGER calculos_imutaveis BEFORE UPDATE ON calculos
    WHEN NEW.fonte IS NOT OLD.fonte OR NEW.checksum IS NOT OLD.checksum
      OR NEW.versao IS NOT OLD.versao OR NEW.modelo_id IS NOT OLD.modelo_id
    BEGIN SELECT RAISE(ABORT, 'o cálculo é imutável: crie uma versão nova'); END;
    CREATE TRIGGER modelos_sem_delete BEFORE DELETE ON modelos
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER calculos_sem_delete BEFORE DELETE ON calculos
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER ligacoes_de_modelo_sem_delete BEFORE DELETE ON ligacoes_de_modelo
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER valores_de_parametro_sem_delete BEFORE DELETE ON valores_de_parametro
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
    // 9: Apelido da conta. Em `contas_do_planejamento` a coluna `apelido` (esquema 5) guarda o
    // CÓDIGO da conta (`CX-0001`); o nome curto que o usuário dá à conta ("Reserva") é a
    // coluna nova `apelido_da_conta`, opcional. Só soma uma coluna: nada se apaga e o gatilho
    // que proíbe DELETE continua valendo (tirar o apelido deixa o campo vazio).
    "
    ALTER TABLE contas_do_planejamento ADD COLUMN apelido_da_conta TEXT;
    ",
    // 10: Pagamentos informados que somam (spec 18, D6). O pago informado deixa de ser uma
    // exceção de valor único e passa a ser a soma de `pagamento_informado`; a conversão das
    // exceções antigas é o passo em Rust `converter_pago_informado` (a data nula vira o
    // vencimento, que só o motor sabe). `hub_acao` guarda o id de cada ação do Chico Hub já
    // aplicada (idempotência: o id e a alteração gravam na mesma transação). `para_resolver`
    // guarda o que o usuário informou e o banco desmente. Sem DELETE: desfazer deixa a linha
    // marcada.
    "
    CREATE TABLE pagamento_informado (
        id         TEXT PRIMARY KEY,
        ocorrencia TEXT NOT NULL,
        valor      INTEGER NOT NULL CHECK (valor > 0),
        data       TEXT NOT NULL,
        prova      TEXT,
        ordem      TEXT,
        origem     TEXT NOT NULL,
        autor      TEXT NOT NULL,
        criado_em  TEXT NOT NULL,
        desfeito   INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX pagamento_informado_por_ocorrencia ON pagamento_informado (ocorrencia);

    CREATE TABLE hub_acao (
        id        TEXT PRIMARY KEY,
        tipo      TEXT NOT NULL,
        resultado TEXT NOT NULL,
        em        TEXT NOT NULL
    );

    CREATE TABLE para_resolver (
        id           TEXT PRIMARY KEY,
        ocorrencia   TEXT NOT NULL,
        motivo       TEXT NOT NULL,
        criado_em    TEXT NOT NULL,
        resolvido_em TEXT
    );

    CREATE TRIGGER pagamento_informado_sem_delete BEFORE DELETE ON pagamento_informado
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER hub_acao_sem_update BEFORE UPDATE ON hub_acao
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER hub_acao_sem_delete BEFORE DELETE ON hub_acao
    BEGIN SELECT RAISE(ABORT, 'o histórico só cresce'); END;
    CREATE TRIGGER para_resolver_sem_delete BEFORE DELETE ON para_resolver
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
    // 11: a fila de ordens do Hub (spec 18, F3): a nota de um envio, ou uma busca, que a Rita
    // atende depois. O id do envio é `envio:<shareId>`, então reenfileirar não duplica.
    "
    CREATE TABLE ordem_do_hub (
        id               TEXT PRIMARY KEY,
        origem           TEXT NOT NULL CHECK (origem IN ('busca', 'envio')),
        texto            TEXT NOT NULL,
        dia_do_envio     TEXT NOT NULL,
        ocorrencia       TEXT,
        documento_sha256 TEXT,
        criada_em        TEXT NOT NULL,
        estado           TEXT NOT NULL DEFAULT 'nova',
        resposta         TEXT
    );
    CREATE INDEX ordem_do_hub_por_estado ON ordem_do_hub (estado, criada_em);
    CREATE TRIGGER ordem_do_hub_sem_delete BEFORE DELETE ON ordem_do_hub
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
    // 12: as ordens à Rita no Hub (spec 18, F2). `proposta_do_hub` prende a proposta que nasceu de
    // uma ordem à revisão da ocorrência daquele momento (F2-CA-05): aprovar com a ocorrência já
    // diferente não grava. A ordem que responde a uma pergunta da Rita guarda qual pergunta e qual
    // opção o usuário escolheu. Só soma: nada se apaga.
    "
    CREATE TABLE proposta_do_hub (
        proposta_id TEXT PRIMARY KEY,
        ocorrencia  TEXT NOT NULL,
        revisao     TEXT NOT NULL,
        ordem       TEXT,
        criada_em   TEXT NOT NULL
    );
    CREATE TRIGGER proposta_do_hub_sem_delete BEFORE DELETE ON proposta_do_hub
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ALTER TABLE ordem_do_hub ADD COLUMN responde_a_pergunta TEXT;
    ALTER TABLE ordem_do_hub ADD COLUMN responde_a_opcao TEXT;
    ",
    // 13: o ciclo do card de onde a ordem saiu (`AAAA-MM`, o nome do `Ciclo`). A Rita recebe o
    // ciclo como contexto: as ferramentas listam as ocorrências daquele ciclo. Só soma: ordens
    // antigas ficam com `NULL` (o ciclo de hoje).
    "
    ALTER TABLE ordem_do_hub ADD COLUMN ciclo TEXT;
    ",
    // 14: os vigias (spec 19, F2). `vigias` é a lista de um compromisso a partir de `desde`
    // (JSON; nula = lista tirada). `vigia_recusas` guarda o que o usuário recusou (`achado`
    // vazio = a própria pergunta). `vigia_efeitos` prende à ligação o valor do mês e o pago
    // informado que ela trouxe, para saírem junto quando ela é desfeita. `vigia_respostas`
    // faz a resposta valer uma vez só. As assinaturas viram vigias do banco no passo em Rust
    // `copiar_assinaturas`. Sem DELETE.
    "
    CREATE TABLE vigias (
        recorrente_id TEXT NOT NULL REFERENCES recorrentes(id),
        desde         TEXT NOT NULL,
        vigias        TEXT,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        PRIMARY KEY (recorrente_id, desde)
    );

    CREATE TABLE vigia_recusas (
        pergunta      TEXT NOT NULL,
        achado        TEXT NOT NULL,
        recorrente_id TEXT,
        ocorrencia    TEXT,
        quando        TEXT NOT NULL,
        autor         TEXT NOT NULL,
        desfeita      INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (pergunta, achado)
    );

    CREATE TABLE vigia_efeitos (
        ocorrencia TEXT NOT NULL,
        achado     TEXT NOT NULL,
        excecao    TEXT,
        pagamento  TEXT,
        -- A faixa que a resposta 'alargar' mudou (JSON de `FaixaAlargada`): desfazer a
        -- ligação devolve a de antes.
        faixa      TEXT,
        -- O IOF conciliado junto com esta compra: sai e volta com ela.
        junto      TEXT,
        PRIMARY KEY (ocorrencia, achado)
    );

    CREATE TABLE vigia_respostas (
        pergunta     TEXT PRIMARY KEY,
        historico_id TEXT NOT NULL,
        recibo       TEXT NOT NULL
    );

    CREATE INDEX conciliacoes_por_movimento ON conciliacoes (movimento);

    CREATE TRIGGER vigias_sem_delete BEFORE DELETE ON vigias
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER vigia_recusas_sem_delete BEFORE DELETE ON vigia_recusas
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER vigia_efeitos_sem_delete BEFORE DELETE ON vigia_efeitos
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    CREATE TRIGGER vigia_respostas_sem_delete BEFORE DELETE ON vigia_respostas
    BEGIN SELECT RAISE(ABORT, 'a exclusão é lógica'); END;
    ",
];

impl From<rusqlite::Error> for ErroDoPlanejamento {
    fn from(e: rusqlite::Error) -> Self {
        ErroDoPlanejamento::Banco(e.to_string())
    }
}

impl From<serde_json::Error> for ErroDoPlanejamento {
    fn from(e: serde_json::Error) -> Self {
        ErroDoPlanejamento::Banco(format!("json: {e}"))
    }
}

pub(crate) fn json<T: Serialize>(valor: &T) -> Resultado<String> {
    Ok(serde_json::to_string(valor)?)
}

pub(crate) fn de_json<T: DeserializeOwned>(texto: &str) -> Resultado<T> {
    Ok(serde_json::from_str(texto)?)
}

pub(crate) fn ler_data(texto: &str) -> Resultado<Data> {
    Data::de_iso(texto).ok_or_else(|| ErroDoPlanejamento::Banco("data inválida no banco".into()))
}

pub(crate) fn ler_competencia(texto: &str) -> Resultado<Competencia> {
    Competencia::de_texto(texto)
        .ok_or_else(|| ErroDoPlanejamento::Banco("competência inválida no banco".into()))
}

/// O planejamento no SQLite. Quem escreve e quem lê passam por aqui.
#[derive(Debug)]
pub struct Banco {
    conexao: Connection,
}

impl Banco {
    /// Abre (ou cria, com permissão 0600 em Unix) o arquivo e migra até a versão atual.
    ///
    /// # Errors
    /// Falha do SQLite, ou banco criado por uma versão mais nova do app.
    pub fn abrir(caminho: impl AsRef<Path>) -> Resultado<Banco> {
        let caminho = caminho.as_ref();
        criar_privado(caminho)?;
        let conexao = Connection::open(caminho)?;
        Banco::preparar(conexao, Some(caminho))
    }

    /// Um banco só na memória, para testes.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn em_memoria() -> Resultado<Banco> {
        Banco::preparar(Connection::open_in_memory()?, None)
    }

    fn preparar(conexao: Connection, caminho: Option<&Path>) -> Resultado<Banco> {
        conexao.busy_timeout(ESPERA_OCUPADO)?;
        // `journal_mode` devolve uma linha; em memória ele fica em `memory`, e tudo bem.
        conexao.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        conexao.pragma_update(None, "foreign_keys", true)?;
        conexao.pragma_update(None, "synchronous", "NORMAL")?;
        let mut banco = Banco { conexao };
        banco.migrar(caminho)?;
        crate::modelo::semear_fabrica(&banco.conexao)?;
        Ok(banco)
    }

    fn migrar(&mut self, caminho: Option<&Path>) -> Resultado<()> {
        let atual = self.versao_do_esquema()?;
        if atual > VERSAO_DO_ESQUEMA {
            return Err(ErroDoPlanejamento::Banco(format!(
                "o banco é da versão {atual}; este app só entende até a {VERSAO_DO_ESQUEMA}"
            )));
        }
        // Regra do cofre: antes de mexer em dado existente, a cópia íntegra. Banco novo
        // (versão 0) e banco em memória não têm o que proteger.
        if let (Some(caminho), true) = (caminho, atual > 0 && atual < VERSAO_DO_ESQUEMA) {
            backup_antes_de_migrar(&self.conexao, caminho)?;
        }
        for (indice, sql) in MIGRACOES.iter().enumerate().skip(atual as usize) {
            let tx = self.conexao.transaction()?;
            tx.execute_batch(sql)?;
            if indice + 1 == 10 {
                converter_pago_informado(&tx)?;
            }
            if indice + 1 == 14 {
                copiar_assinaturas(&tx)?;
            }
            tx.pragma_update(
                None,
                "user_version",
                i64::try_from(indice + 1).unwrap_or(i64::MAX),
            )?;
            tx.commit()?;
        }
        Ok(())
    }

    /// `PRAGMA user_version` agora.
    ///
    /// # Errors
    /// Falha do SQLite.
    pub fn versao_do_esquema(&self) -> Resultado<u32> {
        Ok(self
            .conexao
            .query_row("PRAGMA user_version", [], |l| l.get(0))?)
    }

    /// A conexão, para leitura e para as transações do serviço.
    pub fn conexao(&self) -> &Connection {
        &self.conexao
    }

    pub(crate) fn conexao_mut(&mut self) -> &mut Connection {
        &mut self.conexao
    }
}

fn falha_de_backup(motivo: impl fmt::Display) -> ErroDoPlanejamento {
    ErroDoPlanejamento::Banco(format!(
        "não consegui fazer o backup do planejamento antes de migrar ({motivo}): nada foi migrado"
    ))
}

/// Copia o banco, pela API de backup do SQLite (consistente com o WAL), para
/// `<pasta do arquivo>/backups/migracao-AAAAMMDD-HHMMSS/planejamento.sqlite` (UTC) e roda
/// `PRAGMA integrity_check` na cópia. Qualquer falha devolve erro e a migração não acontece.
fn backup_antes_de_migrar(origem: &Connection, caminho: &Path) -> Resultado<()> {
    use rusqlite::backup::{Backup, StepResult};

    let pasta = match caminho.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let carimbo: String = rfc3339(agora_unix())
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    let dir = pasta
        .join("backups")
        .join(format!("migracao-{}-{}", &carimbo[..8], &carimbo[8..14]));
    let destino = dir.join("planejamento.sqlite");
    std::fs::create_dir_all(&dir).map_err(falha_de_backup)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
            .map_err(falha_de_backup)?;
    }
    let copiar = || -> Resultado<()> {
        let mut copia = Connection::open(&destino).map_err(falha_de_backup)?;
        {
            let backup = Backup::new(origem, &mut copia).map_err(falha_de_backup)?;
            loop {
                match backup.step(-1).map_err(falha_de_backup)? {
                    StepResult::Done => break,
                    StepResult::More => {}
                    _ => std::thread::sleep(Duration::from_millis(20)),
                }
            }
        }
        let integro: String = copia
            .query_row("PRAGMA integrity_check", [], |l| l.get(0))
            .map_err(falha_de_backup)?;
        if integro != "ok" {
            return Err(falha_de_backup("a cópia não passou no integrity_check"));
        }
        // Um arquivo só, sem `-wal`.
        copia
            .query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))
            .map_err(falha_de_backup)?;
        copia.close().map_err(|(_, e)| falha_de_backup(e))
    };
    let resultado = copiar();
    if resultado.is_err() {
        // Não deixa uma cópia ruim parecendo backup.
        let _ = std::fs::remove_dir_all(&dir);
        return resultado;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&destino, std::fs::Permissions::from_mode(0o600))
            .map_err(falha_de_backup)?;
    }
    Ok(())
}

/// Passo em Rust da migração 10: cada exceção `pago_informado` viva vira um pagamento
/// informado (origem `migrado`, mesmo valor, data e autor). Data nula vira o vencimento da
/// ocorrência; se o motor não a acha mais, o dia em que a exceção foi gravada. A exceção
/// antiga fica no banco, mas deixa de valer na projeção. Valor que não é positivo não cabe
/// no modelo novo e fica só na exceção.
fn converter_pago_informado(c: &Connection) -> Resultado<()> {
    let linhas: Vec<(String, String, String, String, String)> = {
        let mut stmt = c.prepare(
            "SELECT recorrente_id, ocorrencia, excecao, quando, autor FROM excecoes
             WHERE tipo = 'pago_informado' AND desfeita = 0 ORDER BY rowid",
        )?;
        stmt.query_map([], |l| {
            Ok((l.get(0)?, l.get(1)?, l.get(2)?, l.get(3)?, l.get(4)?))
        })?
        .collect::<Result<_, _>>()?
    };
    for (recorrente, ocorrencia, excecao, quando, autor) in linhas {
        let Ok(Excecao::PagoInformado { valor, data }) = de_json::<Excecao>(&excecao) else {
            continue;
        };
        if valor.0 <= 0 {
            continue;
        }
        let id_oc = IdOcorrencia::de_texto(&ocorrencia)
            .ok_or_else(|| ErroDoPlanejamento::Banco("ocorrência inválida no banco".into()))?;
        let data = match data {
            Some(d) => d,
            None => vencimento_da(c, &recorrente, &id_oc)?
                .or_else(|| quando.get(..10).and_then(Data::de_iso))
                .unwrap_or_else(|| id_oc.competencia.dia(1)),
        };
        c.execute(
            "INSERT INTO pagamento_informado
                 (id, ocorrencia, valor, data, prova, ordem, origem, autor, criado_em, desfeito)
             VALUES (?1, ?2, ?3, ?4, NULL, NULL, 'migrado', ?5, ?6, 0)",
            params![
                novo_id(c, "pag")?,
                ocorrencia,
                valor.0,
                data.to_string(),
                autor,
                quando
            ],
        )?;
    }
    Ok(())
}

/// Passo em Rust da migração 14: cada assinatura vira um vigia do banco **ativo**, desde a
/// primeira versão do compromisso, na conta pareada do código de hoje (se houver). A
/// assinatura continua lá, para o caminho antigo.
fn copiar_assinaturas(c: &Connection) -> Resultado<()> {
    let pares = ler_pares_de_conta(c)?;
    let agora = rfc3339(agora_unix());
    for (recorrente, assinatura) in ler_assinaturas(c)? {
        let Some(rec) = ler_recorrentes(c, Some(&recorrente), true)?
            .into_iter()
            .next()
        else {
            continue;
        };
        let (Some(primeira), Some(ultima)) = (rec.versoes.first(), rec.versoes.last()) else {
            continue;
        };
        let vigia = Vigia {
            id: format!("vig_assinatura_{recorrente}"),
            estado: EstadoDoVigia::Ativo,
            procura: Procura::Banco {
                conta: ultima
                    .conta
                    .as_deref()
                    .and_then(|a| pares.get(a.trim()))
                    .cloned(),
                quem: Quem {
                    texto: Some(assinatura.texto),
                    ..Quem::default()
                },
            },
            faixa: None,
        };
        if vigia.motivo_de_invalidez().is_some() {
            continue;
        }
        c.execute(
            "INSERT INTO vigias (recorrente_id, desde, vigias, quando, autor)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                recorrente,
                primeira.desde.to_string(),
                json(&vec![vigia])?,
                agora,
                json(&Autor::Regra {
                    regra: "vigia:migracao".to_owned()
                })?
            ],
        )?;
    }
    Ok(())
}

/// As listas de vigias vivas, por compromisso e `desde`.
pub(crate) fn ler_vigias(
    c: &Connection,
    so_o: Option<&str>,
) -> Resultado<Vec<VigiasDoCompromisso>> {
    let mut stmt = c.prepare(
        "SELECT recorrente_id, desde, vigias FROM vigias
         WHERE vigias IS NOT NULL AND (?1 IS NULL OR recorrente_id = ?1)
         ORDER BY recorrente_id, desde",
    )?;
    let linhas = stmt
        .query_map(params![so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    linhas
        .into_iter()
        .map(|(recorrente, desde, vigias)| {
            Ok(VigiasDoCompromisso {
                recorrente,
                desde: ler_competencia(&desde)?,
                vigias: de_json(&vigias)?,
            })
        })
        .collect()
}

/// O vencimento (com o adiamento) da ocorrência, se o motor ainda a projeta.
fn vencimento_da(
    c: &Connection,
    recorrente: &str,
    ocorrencia: &IdOcorrencia,
) -> Resultado<Option<Data>> {
    let Some((rec, excecoes, conciliacoes, pagamentos)) = carregar_um(c, recorrente)? else {
        return Ok(None);
    };
    let qualquer_dia = Data {
        ano: 2000,
        mes: 1,
        dia: 1,
    };
    Ok(crate::projecao::projetar_competencias_seguindo(
        &rec,
        &excecoes,
        &conciliacoes,
        [ocorrencia.competencia],
        qualquer_dia,
        None,
        crate::projecao::Apoio {
            pagamentos: &pagamentos,
            ..Default::default()
        },
    )
    .into_iter()
    .find(|o| o.id == *ocorrencia)
    .map(|o| o.vencimento))
}

/// Cria o arquivo vazio com 0600 antes de o SQLite abri-lo (os arquivos `-wal` e `-shm`
/// herdam a permissão do principal).
fn criar_privado(caminho: &Path) -> Resultado<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(caminho)
            .map(|_| ())
            .map_err(|e| ErroDoPlanejamento::Banco(format!("não consegui criar o arquivo: {e}")))
    }
    #[cfg(not(unix))]
    {
        let _ = caminho;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------
// Leitura
// ---------------------------------------------------------------------------------------

/// Tudo o que a projeção precisa, lido de uma vez.
#[derive(Debug, Default)]
pub(crate) struct Dados {
    pub recorrentes: Vec<Recorrente>,
    pub excecoes: HashMap<String, Vec<ExcecaoGravada>>,
    pub conciliacoes: HashMap<String, Vec<Conciliacao>>,
    /// Os pagamentos informados vivos, por recorrente.
    pub pagamentos: HashMap<String, Vec<PagamentoInformado>>,
    pub grupos: Vec<Grupo>,
    /// O início do acompanhamento, se definido.
    pub inicio: Option<Data>,
    /// Os compromissos cujo valor segue uma rubrica (veja [`ler_rubricas_seguidas`]).
    pub seguidas: HashMap<String, Vec<Seguida>>,
    /// Os compromissos ligados a um Modelo de compromisso (por id do compromisso).
    pub modelos: HashMap<String, crate::modelo::LigacaoLida>,
}

impl Dados {
    /// O que a projeção de `id` recebe de fora: as rubricas seguidas e o Cálculo.
    pub fn apoio_de<'a>(
        &'a self,
        id: &str,
        calculados: &'a HashMap<Competencia, crate::modelo::Calculado>,
    ) -> crate::projecao::Apoio<'a> {
        crate::projecao::Apoio {
            seguidas: self.seguidas_de(id),
            calculados: Some(calculados),
            pagamentos: self.pagamentos_de(id),
        }
    }

    pub fn ligacao_de(&self, id: &str) -> Option<&crate::modelo::LigacaoLida> {
        self.modelos.get(id)
    }

    pub fn seguidas_de(&self, id: &str) -> &[Seguida] {
        self.seguidas.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn excecoes_de(&self, id: &str) -> &[ExcecaoGravada] {
        self.excecoes.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn conciliacoes_de(&self, id: &str) -> &[Conciliacao] {
        self.conciliacoes.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn pagamentos_de(&self, id: &str) -> &[PagamentoInformado] {
        self.pagamentos.get(id).map_or(&[], Vec::as_slice)
    }
}

struct LinhaDeRecorrente {
    id: String,
    nome: String,
    grupo: String,
    subgrupo: Option<String>,
    posicao: i64,
    natureza: String,
    prazo: String,
    arquivado: bool,
    excluido: Option<String>,
    versao_do_registro: i64,
}

fn linha_de_recorrente(l: &Row<'_>) -> rusqlite::Result<LinhaDeRecorrente> {
    Ok(LinhaDeRecorrente {
        id: l.get(0)?,
        nome: l.get(1)?,
        grupo: l.get(2)?,
        subgrupo: l.get(3)?,
        posicao: l.get(4)?,
        natureza: l.get(5)?,
        prazo: l.get(6)?,
        arquivado: l.get(7)?,
        excluido: l.get(8)?,
        versao_do_registro: l.get(9)?,
    })
}

const COLUNAS_DE_RECORRENTE: &str =
    "id, nome, grupo, subgrupo, posicao, natureza, prazo, arquivado, excluido, versao_do_registro";

struct LinhaDeVersao {
    recorrente_id: String,
    versao: Versao,
}

fn ler_versoes(conexao: &Connection, so_o: Option<&str>) -> Resultado<Vec<LinhaDeVersao>> {
    let mut stmt = conexao.prepare(
        "SELECT recorrente_id, id, desde, valor, certeza, fonte, frequencia,
                conta, centro, fornecedor, categoria, nota
         FROM versoes WHERE (?1 IS NULL OR recorrente_id = ?1)
         ORDER BY recorrente_id, desde",
    )?;
    let brutas = stmt
        .query_map(params![so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
                l.get::<_, Option<i64>>(3)?,
                l.get::<_, String>(4)?,
                l.get::<_, String>(5)?,
                l.get::<_, String>(6)?,
                [
                    l.get::<_, Option<String>>(7)?,
                    l.get::<_, Option<String>>(8)?,
                    l.get::<_, Option<String>>(9)?,
                    l.get::<_, Option<String>>(10)?,
                    l.get::<_, Option<String>>(11)?,
                ],
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    brutas
        .into_iter()
        .map(
            |(
                recorrente_id,
                id,
                desde,
                valor,
                certeza,
                fonte,
                frequencia,
                [conta, centro, fornecedor, categoria, nota],
            )| {
                Ok(LinhaDeVersao {
                    recorrente_id,
                    versao: Versao {
                        id,
                        desde: ler_competencia(&desde)?,
                        valor: valor.map(Centavos),
                        certeza: de_json(&certeza)?,
                        fonte: de_json(&fonte)?,
                        frequencia: de_json(&frequencia)?,
                        conta,
                        centro,
                        fornecedor,
                        categoria,
                        nota,
                    },
                })
            },
        )
        .collect()
}

fn ler_pausas(conexao: &Connection, so_o: Option<&str>) -> Resultado<HashMap<String, Vec<Pausa>>> {
    let mut stmt = conexao.prepare(
        "SELECT recorrente_id, id, desde, ate, motivo FROM pausas
         WHERE (?1 IS NULL OR recorrente_id = ?1) ORDER BY desde, rowid",
    )?;
    let brutas = stmt
        .query_map(params![so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
                l.get::<_, Option<String>>(3)?,
                l.get::<_, String>(4)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut mapa: HashMap<String, Vec<Pausa>> = HashMap::new();
    for (recorrente_id, id, desde, ate, motivo) in brutas {
        mapa.entry(recorrente_id).or_default().push(Pausa {
            id,
            desde: ler_competencia(&desde)?,
            ate: ate.as_deref().map(ler_competencia).transpose()?,
            motivo,
        });
    }
    Ok(mapa)
}

fn ler_cancelamentos(
    conexao: &Connection,
    so_o: Option<&str>,
) -> Resultado<HashMap<String, Cancelamento>> {
    let mut stmt = conexao.prepare(
        "SELECT recorrente_id, desde, motivo, comprovado FROM cancelamentos
         WHERE desfeito = 0 AND (?1 IS NULL OR recorrente_id = ?1)",
    )?;
    let brutas = stmt
        .query_map(params![so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
                l.get::<_, bool>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut mapa = HashMap::new();
    for (recorrente_id, desde, motivo, comprovado) in brutas {
        mapa.insert(
            recorrente_id,
            Cancelamento {
                desde: ler_competencia(&desde)?,
                motivo,
                comprovado,
            },
        );
    }
    Ok(mapa)
}

/// Os recorrentes (com versões, pausas e cancelamento), na ordem de criação.
/// `id` restringe a um; `incluir_excluidos = false` tira os de exclusão lógica.
pub(crate) fn ler_recorrentes(
    conexao: &Connection,
    id: Option<&str>,
    incluir_excluidos: bool,
) -> Resultado<Vec<Recorrente>> {
    let mut stmt = conexao.prepare(&format!(
        "SELECT {COLUNAS_DE_RECORRENTE} FROM recorrentes
         WHERE (?1 IS NULL OR id = ?1) AND (?2 OR excluido IS NULL)
         ORDER BY rowid"
    ))?;
    let linhas = stmt
        .query_map(params![id, incluir_excluidos], linha_de_recorrente)?
        .collect::<Result<Vec<_>, _>>()?;
    let mut versoes: HashMap<String, Vec<Versao>> = HashMap::new();
    for l in ler_versoes(conexao, id)? {
        versoes.entry(l.recorrente_id).or_default().push(l.versao);
    }
    let mut pausas = ler_pausas(conexao, id)?;
    let mut cancelamentos = ler_cancelamentos(conexao, id)?;
    linhas
        .into_iter()
        .map(|l| {
            Ok(Recorrente {
                versoes: versoes.remove(&l.id).unwrap_or_default(),
                pausas: pausas.remove(&l.id).unwrap_or_default(),
                cancelamento: cancelamentos.remove(&l.id),
                natureza: de_json(&l.natureza)?,
                prazo: de_json(&l.prazo)?,
                excluido: l.excluido.as_deref().map(de_json::<Exclusao>).transpose()?,
                id: l.id,
                nome: l.nome,
                grupo: l.grupo,
                subgrupo: l.subgrupo,
                posicao: l.posicao,
                arquivado: l.arquivado,
                versao_do_registro: l.versao_do_registro,
            })
        })
        .collect()
}

pub(crate) fn ler_excecoes(
    conexao: &Connection,
    so_o: Option<&str>,
) -> Resultado<HashMap<String, Vec<ExcecaoGravada>>> {
    let mut stmt = conexao.prepare(
        "SELECT id, recorrente_id, competencia, parcela, excecao, quando, autor, desfeita
         FROM excecoes WHERE (?1 IS NULL OR recorrente_id = ?1) ORDER BY rowid",
    )?;
    let brutas = stmt
        .query_map(params![so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
                l.get::<_, Option<u32>>(3)?,
                l.get::<_, String>(4)?,
                l.get::<_, String>(5)?,
                l.get::<_, String>(6)?,
                l.get::<_, bool>(7)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut mapa: HashMap<String, Vec<ExcecaoGravada>> = HashMap::new();
    for (id, recorrente_id, competencia, parcela, excecao, quando, autor, desfeita) in brutas {
        mapa.entry(recorrente_id.clone())
            .or_default()
            .push(ExcecaoGravada {
                id,
                ocorrencia: IdOcorrencia {
                    recorrente: recorrente_id,
                    competencia: ler_competencia(&competencia)?,
                    parcela,
                },
                excecao: de_json(&excecao)?,
                quando,
                autor: de_json::<Autor>(&autor)?,
                desfeita,
            });
    }
    Ok(mapa)
}

pub(crate) fn ler_conciliacoes(
    conexao: &Connection,
    so_o: Option<&str>,
) -> Resultado<HashMap<String, Vec<Conciliacao>>> {
    let mut stmt = conexao.prepare(
        "SELECT recorrente_id, competencia, parcela, movimento, valor, data, confirmada
         FROM conciliacoes WHERE desfeita = 0 AND (?1 IS NULL OR recorrente_id = ?1)
         ORDER BY rowid",
    )?;
    let brutas = stmt
        .query_map(params![so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, Option<u32>>(2)?,
                l.get::<_, String>(3)?,
                l.get::<_, i64>(4)?,
                l.get::<_, String>(5)?,
                l.get::<_, bool>(6)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut mapa: HashMap<String, Vec<Conciliacao>> = HashMap::new();
    for (recorrente_id, competencia, parcela, movimento, valor, data, confirmada) in brutas {
        mapa.entry(recorrente_id.clone())
            .or_default()
            .push(Conciliacao {
                ocorrencia: IdOcorrencia {
                    recorrente: recorrente_id,
                    competencia: ler_competencia(&competencia)?,
                    parcela,
                },
                movimento,
                valor: Centavos(valor),
                data: ler_data(&data)?,
                confirmada,
            });
    }
    Ok(mapa)
}

/// Os pagamentos informados, por recorrente. `so_o` restringe a um recorrente;
/// `incluir_desfeitos = false` tira os desfeitos. Do mais antigo ao mais novo.
pub(crate) fn ler_pagamentos(
    conexao: &Connection,
    so_o: Option<&str>,
    incluir_desfeitos: bool,
) -> Resultado<HashMap<String, Vec<PagamentoInformado>>> {
    let mut stmt = conexao.prepare(
        "SELECT id, ocorrencia, valor, data, prova, ordem, origem, autor, criado_em, desfeito
         FROM pagamento_informado
         WHERE (?1 OR desfeito = 0)
           AND (?2 IS NULL OR (ocorrencia >= ?2 || ':' AND ocorrencia < ?2 || ';'))
         ORDER BY data, rowid",
    )?;
    let linhas = stmt
        .query_map(params![incluir_desfeitos, so_o], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, i64>(2)?,
                l.get::<_, String>(3)?,
                l.get::<_, Option<String>>(4)?,
                l.get::<_, Option<String>>(5)?,
                l.get::<_, String>(6)?,
                l.get::<_, String>(7)?,
                l.get::<_, String>(8)?,
                l.get::<_, bool>(9)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut mapa: HashMap<String, Vec<PagamentoInformado>> = HashMap::new();
    for (id, ocorrencia, valor, data, prova, ordem, origem, autor, criado_em, desfeito) in linhas {
        let ocorrencia = IdOcorrencia::de_texto(&ocorrencia)
            .ok_or_else(|| ErroDoPlanejamento::Banco("ocorrência inválida no banco".into()))?;
        if so_o.is_some_and(|r| ocorrencia.recorrente != r) {
            continue;
        }
        mapa.entry(ocorrencia.recorrente.clone())
            .or_default()
            .push(PagamentoInformado {
                id,
                ocorrencia,
                valor: Centavos(valor),
                data: ler_data(&data)?,
                prova,
                ordem,
                origem: OrigemDoPagamento::de_texto(&origem).ok_or_else(|| {
                    ErroDoPlanejamento::Banco("origem de pagamento inválida".into())
                })?,
                autor: de_json(&autor)?,
                criado_em,
                desfeito,
            });
    }
    Ok(mapa)
}

/// Os itens de Para resolver ainda abertos, do mais antigo ao mais novo.
pub(crate) fn ler_para_resolver(conexao: &Connection) -> Resultado<Vec<ItemParaResolver>> {
    let mut stmt = conexao.prepare(
        "SELECT id, ocorrencia, motivo, criado_em FROM para_resolver
         WHERE resolvido_em IS NULL ORDER BY criado_em, rowid",
    )?;
    let linhas = stmt
        .query_map([], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
                l.get::<_, String>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    linhas
        .into_iter()
        .map(|(id, ocorrencia, motivo, criado_em)| {
            Ok(ItemParaResolver {
                id,
                ocorrencia: IdOcorrencia::de_texto(&ocorrencia).ok_or_else(|| {
                    ErroDoPlanejamento::Banco("ocorrência inválida no banco".into())
                })?,
                motivo,
                criado_em,
            })
        })
        .collect()
}

pub(crate) fn ler_grupos(conexao: &Connection) -> Resultado<Vec<Grupo>> {
    let mut stmt = conexao.prepare("SELECT nome, posicao FROM grupos ORDER BY posicao, nome")?;
    let grupos = stmt
        .query_map([], |l| {
            Ok(Grupo {
                nome: l.get(0)?,
                posicao: l.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(grupos)
}

/// Tudo de uma vez: o controle e o calendário projetam a partir disto.
pub(crate) fn carregar_dados(conexao: &Connection) -> Resultado<Dados> {
    Ok(Dados {
        recorrentes: ler_recorrentes(conexao, None, false)?,
        excecoes: ler_excecoes(conexao, None)?,
        conciliacoes: ler_conciliacoes(conexao, None)?,
        pagamentos: ler_pagamentos(conexao, None, false)?,
        grupos: ler_grupos(conexao)?,
        inicio: ler_inicio(conexao)?,
        seguidas: ler_rubricas_seguidas(conexao)?,
        modelos: crate::modelo::ler_ligacoes(conexao, None)?,
    })
}

/// Desde `desde`, o valor que a rubrica ligada dá ao compromisso (a soma das rubricas de
/// desconto que apontam para ele); `None` quando a composição daquela data não o cita mais.
pub(crate) type Seguida = (Competencia, Option<Centavos>);

/// Para cada compromisso citado por `Rubrica::recorrente` em alguma composição, a série
/// (ordenada por `desde`) de quanto a composição vigente diz que ele vale. Alimenta o
/// previsto do desconto em folha (spec 12, D4).
pub(crate) fn ler_rubricas_seguidas(
    conexao: &Connection,
) -> Resultado<HashMap<String, Vec<Seguida>>> {
    let mut stmt = conexao
        .prepare("SELECT recorrente_id, desde, rubricas FROM composicoes ORDER BY desde, rowid")?;
    let linhas = stmt
        .query_map([], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, String>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut composicoes: Vec<(String, Competencia, Vec<crate::Rubrica>)> = Vec::new();
    for (dono, desde, rubricas) in linhas {
        composicoes.push((dono, ler_competencia(&desde)?, de_json(&rubricas)?));
    }
    let mut citados: Vec<(String, String)> = composicoes
        .iter()
        .flat_map(|(dono, _, rubricas)| {
            rubricas
                .iter()
                .filter_map(|r| r.recorrente.clone())
                .map(|alvo| (dono.clone(), alvo))
        })
        .collect();
    citados.sort();
    citados.dedup();
    let mut mapa: HashMap<String, Vec<Seguida>> = HashMap::new();
    for (dono, alvo) in citados {
        for (_, desde, rubricas) in composicoes.iter().filter(|(d, _, _)| *d == dono) {
            let somas: Vec<i64> = rubricas
                .iter()
                .filter(|r| {
                    r.tipo == crate::TipoDeRubrica::Desconto
                        && r.recorrente.as_deref() == Some(alvo.as_str())
                })
                .map(|r| r.valor.0)
                .collect();
            let valor = (!somas.is_empty()).then(|| Centavos(somas.iter().sum()));
            mapa.entry(alvo.clone()).or_default().push((*desde, valor));
        }
    }
    for serie in mapa.values_mut() {
        serie.sort_by_key(|(desde, _)| *desde);
    }
    Ok(mapa)
}

/// O valor que a rubrica dá ao compromisso na competência, se a composição vigente o cita.
pub(crate) fn valor_seguido(seguidas: &[Seguida], competencia: Competencia) -> Option<Centavos> {
    seguidas
        .iter()
        .rfind(|(desde, _)| *desde <= competencia)
        .and_then(|(_, valor)| *valor)
}

/// A conciliação (ocorrência, movimento) já foi desfeita alguma vez?
pub(crate) fn conciliacao_foi_desfeita(
    conexao: &Connection,
    ocorrencia: &str,
    movimento: &str,
) -> Resultado<bool> {
    existe(
        conexao,
        "SELECT 1 FROM conciliacoes WHERE ocorrencia = ?1 AND movimento = ?2 AND sem_automatico = 1",
        params![ocorrencia, movimento],
    )
}

/// O documento já foi desvinculado deste alvo alguma vez (linha com `desvinculado = 1`).
pub(crate) fn documento_foi_desvinculado(
    conexao: &Connection,
    recorrente: &str,
    ocorrencia: Option<&str>,
    sha256: &str,
) -> Resultado<bool> {
    existe(
        conexao,
        "SELECT 1 FROM documentos_vinculados
         WHERE recorrente_id = ?1 AND ocorrencia IS ?2 AND sha256 = ?3 AND desvinculado = 1",
        params![recorrente, ocorrencia, sha256],
    )
}

/// Quem gravou a conciliação (ocorrência, movimento) ainda viva, se alguém.
pub(crate) fn autor_da_conciliacao(
    conexao: &Connection,
    ocorrencia: &str,
    movimento: &str,
) -> Resultado<Option<Autor>> {
    conexao
        .query_row(
            "SELECT autor FROM conciliacoes
             WHERE ocorrencia = ?1 AND movimento = ?2 AND desfeita = 0",
            params![ocorrencia, movimento],
            |l| l.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten()
        .map(|t| de_json::<Autor>(&t))
        .transpose()
}

pub(crate) const CHAVE_INICIO: &str = "inicio_do_acompanhamento";

/// O início do acompanhamento gravado na configuração.
pub(crate) fn ler_inicio(conexao: &Connection) -> Resultado<Option<Data>> {
    conexao
        .query_row(
            "SELECT valor FROM configuracao WHERE chave = ?1",
            params![CHAVE_INICIO],
            |l| l.get::<_, String>(0),
        )
        .optional()?
        .as_deref()
        // Tolera o valor antigo (competência): vira o dia 1.
        .map(|t| ler_data(t).or_else(|_| ler_competencia(t).map(|c| c.dia(1))))
        .transpose()
}

/// Um recorrente com as exceções, as conciliações e os pagamentos informados vivos dele.
pub(crate) type UmRecorrente = (
    Recorrente,
    Vec<ExcecaoGravada>,
    Vec<Conciliacao>,
    Vec<PagamentoInformado>,
);

/// Um recorrente só, com as exceções e conciliações dele.
pub(crate) fn carregar_um(conexao: &Connection, id: &str) -> Resultado<Option<UmRecorrente>> {
    let Some(rec) = ler_recorrentes(conexao, Some(id), true)?.into_iter().next() else {
        return Ok(None);
    };
    let excecoes = ler_excecoes(conexao, Some(id))?
        .remove(id)
        .unwrap_or_default();
    let conciliacoes = ler_conciliacoes(conexao, Some(id))?
        .remove(id)
        .unwrap_or_default();
    let pagamentos = ler_pagamentos(conexao, Some(id), false)?
        .remove(id)
        .unwrap_or_default();
    Ok(Some((rec, excecoes, conciliacoes, pagamentos)))
}

/// Um id novo, aleatório (do próprio SQLite), com prefixo legível.
pub(crate) fn novo_id(conexao: &Connection, prefixo: &str) -> Resultado<String> {
    let sufixo: String = conexao.query_row("SELECT lower(hex(randomblob(8)))", [], |l| l.get(0))?;
    Ok(format!("{prefixo}_{sufixo}"))
}

pub(crate) fn existe(
    conexao: &Connection,
    sql: &str,
    parametros: impl rusqlite::Params,
) -> Resultado<bool> {
    Ok(conexao
        .query_row(sql, parametros, |_| Ok(()))
        .optional()?
        .is_some())
}

// ---------------------------------------------------------------------------------------
// Relógio
// ---------------------------------------------------------------------------------------

/// Segundos desde 1970-01-01 UTC, pelo relógio do sistema.
pub(crate) fn agora_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

/// `AAAA-MM-DDTHH:MM:SSZ` (UTC).
pub(crate) fn rfc3339(segundos_unix: i64) -> String {
    let dias = segundos_unix.div_euclid(86_400);
    let resto = segundos_unix.rem_euclid(86_400);
    format!(
        "{}T{:02}:{:02}:{:02}Z",
        Data::de_dias_desde_1970(dias),
        resto / 3600,
        resto % 3600 / 60,
        resto % 60
    )
}

/// O inverso de [`rfc3339`] (ignora a fração de segundo; só aceita `Z`).
pub(crate) fn de_rfc3339(texto: &str) -> Option<i64> {
    let (dia, hora) = texto.split_once('T')?;
    let data = Data::de_iso(dia)?;
    let hora = hora.get(0..8)?;
    let h: i64 = hora.get(0..2)?.parse().ok()?;
    let m: i64 = hora.get(3..5)?.parse().ok()?;
    let s: i64 = hora.get(6..8)?.parse().ok()?;
    Some(data.dias_desde_1970() * 86_400 + h * 3600 + m * 60 + s)
}

// ---------------------------------------------------------------------------------------
// Composições e documentos vinculados
// ---------------------------------------------------------------------------------------

/// A composição de maior `desde <= competencia` do recorrente.
pub(crate) fn ler_composicao(
    c: &Connection,
    recorrente: &str,
    competencia: Competencia,
) -> Resultado<Option<Composicao>> {
    let linhas: Vec<(String, String, Option<String>, String)> = {
        let mut stmt = c.prepare(
            "SELECT desde, rubricas, documento, origem FROM composicoes
             WHERE recorrente_id = ?1",
        )?;
        stmt.query_map(params![recorrente], |l| {
            Ok((l.get(0)?, l.get(1)?, l.get(2)?, l.get(3)?))
        })?
        .collect::<Result<_, _>>()?
    };
    let mut melhor: Option<Composicao> = None;
    for (desde, rubricas, documento, origem) in linhas {
        let desde = ler_competencia(&desde)?;
        if desde > competencia || melhor.as_ref().is_some_and(|m| m.desde >= desde) {
            continue;
        }
        melhor = Some(Composicao {
            recorrente: recorrente.to_owned(),
            desde,
            rubricas: de_json(&rubricas)?,
            documento,
            origem,
        });
    }
    Ok(melhor)
}

/// Os documentos ativos de um recorrente: só os da regra, ou só os de uma ocorrência.
pub(crate) fn ler_documentos(
    c: &Connection,
    recorrente: &str,
    ocorrencia: Option<&str>,
) -> Resultado<Vec<DocumentoVinculado>> {
    let mut stmt = c.prepare(
        "SELECT id, recorrente_id, ocorrencia, sha256, tipo, nome, data, quando, autor, desvinculado
         FROM documentos_vinculados
         WHERE recorrente_id = ?1 AND desvinculado = 0
           AND (ocorrencia IS NULL OR ocorrencia = ?2)
         ORDER BY quando DESC, rowid DESC",
    )?;
    let linhas = stmt
        .query_map(params![recorrente, ocorrencia], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, Option<String>>(2)?,
                l.get::<_, String>(3)?,
                l.get::<_, String>(4)?,
                l.get::<_, String>(5)?,
                l.get::<_, Option<String>>(6)?,
                l.get::<_, String>(7)?,
                l.get::<_, String>(8)?,
                l.get::<_, bool>(9)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    linhas
        .into_iter()
        .map(
            |(id, rec, oc, sha256, tipo, nome, data, quando, autor, desvinculado)| {
                let alvo = match oc {
                    Some(t) => AlvoDoDocumento::Ocorrencia {
                        id: IdOcorrencia::de_texto(&t).ok_or_else(|| {
                            ErroDoPlanejamento::Banco("ocorrência inválida no banco".into())
                        })?,
                    },
                    None => AlvoDoDocumento::Recorrente { id: rec },
                };
                Ok(DocumentoVinculado {
                    id,
                    alvo,
                    sha256,
                    tipo: de_json(&tipo)?,
                    nome,
                    data: data.as_deref().map(ler_data).transpose()?,
                    quando,
                    autor: de_json(&autor)?,
                    desvinculado,
                })
            },
        )
        .collect()
}

// ---------------------------------------------------------------------------------------
// Contas e assinaturas
// ---------------------------------------------------------------------------------------

/// Os pares confirmados: código da conta (coluna `apelido`) -> conta do extrato (só os que
/// têm conta).
pub(crate) fn ler_pares_de_conta(c: &Connection) -> Resultado<HashMap<String, String>> {
    let mut stmt = c.prepare(
        "SELECT apelido, conta_do_extrato FROM contas_do_planejamento
         WHERE conta_do_extrato IS NOT NULL",
    )?;
    let pares = stmt
        .query_map([], |l| Ok((l.get::<_, String>(0)?, l.get::<_, String>(1)?)))?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(pares)
}

/// Os apelidos das contas: código da conta -> apelido (só os que têm apelido).
pub(crate) fn ler_apelidos_de_conta(c: &Connection) -> Resultado<HashMap<String, String>> {
    let mut stmt = c.prepare(
        "SELECT apelido, apelido_da_conta FROM contas_do_planejamento
         WHERE apelido_da_conta IS NOT NULL AND trim(apelido_da_conta) <> ''",
    )?;
    let apelidos = stmt
        .query_map([], |l| Ok((l.get::<_, String>(0)?, l.get::<_, String>(1)?)))?
        .collect::<Result<HashMap<_, _>, _>>()?;
    Ok(apelidos)
}

/// As assinaturas ativas: recorrente -> assinatura.
pub(crate) fn ler_assinaturas(c: &Connection) -> Resultado<HashMap<String, Assinatura>> {
    let mut stmt = c.prepare(
        "SELECT recorrente_id, texto, janela_dias FROM assinaturas
         WHERE texto IS NOT NULL AND janela_dias IS NOT NULL",
    )?;
    let linhas = stmt
        .query_map([], |l| {
            Ok((
                l.get::<_, String>(0)?,
                l.get::<_, String>(1)?,
                l.get::<_, i64>(2)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(linhas
        .into_iter()
        .map(|(rec, texto, janela)| {
            (
                rec,
                Assinatura {
                    texto,
                    janela_dias: u8::try_from(janela).unwrap_or(u8::MAX),
                },
            )
        })
        .collect())
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn rfc3339_vai_e_volta() {
        let t = 1_794_000_000;
        assert_eq!(de_rfc3339(&rfc3339(t)), Some(t));
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
    }

    #[test]
    fn migra_do_zero_e_nao_repete() {
        let banco = Banco::em_memoria().expect("banco");
        assert_eq!(
            banco.versao_do_esquema().expect("versão"),
            VERSAO_DO_ESQUEMA
        );
    }
}
