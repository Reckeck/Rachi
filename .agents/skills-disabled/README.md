# Отключённые skills

Skills, которые обращаются к внешним сервисам: Strix (облако app.strix.ai или LLM API-ключ) и Caveman Cloud (gateway, облачные отчёты, отправка текста провайдеру). Агенты их не видят: читается только `.agents/skills/`.

Включить обратно: `mv .agents/skills-disabled/<skill> .agents/skills/`.
